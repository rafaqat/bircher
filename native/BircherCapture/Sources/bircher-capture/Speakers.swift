import FluidAudio
import Foundation
import BircherCaptureCore

/// Streaming Sortformer says who speaks on the system track. It hears every voice of the meeting in one
/// stream and keeps one output slot for each voice, so it needs no speaker embeddings and no clustering.
/// It has four slots: a fifth voice shares the slot of another voice.
enum SpeakerModel {
    /// The 2 s chunk. It costs about 2% of one core in real time, and the transcript waits longer than
    /// 2 s for its words.
    static let config = SortformerConfig.efficientV2_1

    static func load() async throws -> SortformerDiarizer {
        let diarizer = SortformerDiarizer(config: config)
        diarizer.initialize(models: try await SortformerModels.loadFromHuggingFace(config: config))
        return diarizer
    }

    static func warning(_ message: String) -> Events.Warning {
        Events.Warning(code: "speakers_unavailable", message: "\(message). The transcript has no speaker labels.")
    }
}

/// Streams one track into the speaker model and reports each chunk of its answer as a `speakers` event.
final class SpeakerTracker {
    /// The model gets a turn after this much new audio. It answers when a chunk of its own is full.
    private static let stepFrames = 16_000

    let track: String
    private let emitter: Emitter
    private let input: AsyncStream<[Float]>
    private let continuation: AsyncStream<[Float]>.Continuation

    init(track: String, emitter: Emitter) {
        self.track = track
        self.emitter = emitter
        (input, continuation) = AsyncStream<[Float]>.makeStream()
    }

    /// Samples fed before the model is ready wait in the stream.
    func feed(_ samples: [Float]) { continuation.yield(samples) }

    func endInput() { continuation.finish() }

    /// Returns each window that it reported.
    @discardableResult
    func run() async -> [SpeakerWindow] {
        var windows: [SpeakerWindow] = []
        do {
            let diarizer = try await SpeakerModel.load()
            let report = { (update: DiarizerTimelineUpdate?) in
                guard let chunk = update?.chunkResult, chunk.finalizedFrameCount > 0 else { return }
                let window = SpeakerWindow(
                    probabilities: chunk.finalizedPredictions,
                    speakers: chunk.finalizedPredictions.count / chunk.finalizedFrameCount,
                    startFrame: chunk.startFrame,
                    frameSeconds: Double(diarizer.timeline.config.frameDurationSeconds))
                windows.append(window)
                self.emitter.emit(Events.Speakers(track: self.track, window: window))
            }
            var waiting = 0
            for await chunk in input {
                try diarizer.addAudio(chunk, sourceSampleRate: 16_000)
                waiting += chunk.count
                guard waiting >= Self.stepFrames else { continue }
                waiting = 0
                report(try diarizer.process())
            }
            report(try diarizer.finalizeSession())
        } catch {
            emitter.emit(SpeakerModel.warning("\(track): \(error)"))
            for await _ in input {}
        }
        return windows
    }
}

/// The offline Pyannote Community-1 pipeline: segmentation, a voice embedding for each stretch of speech,
/// then clustering of the embeddings over the whole file. Only the `speakers` command runs it, to compare
/// it with the streaming model. On the test meetings its error rate is higher (see "Speakers" in
/// `docs/architecture.md`), so no recording and no rebuild uses it.
enum OfflineSpeakers {
    /// One window for the whole file. The slots count the pipeline's speakers in the order they first speak.
    static func window(_ samples: [Float]) async throws -> SpeakerWindow {
        let manager = OfflineDiarizerManager(config: .default)
        try await manager.prepareModels()
        var slots: [String: Int] = [:]
        let spans = try await manager.process(audio: samples).segments
            .sorted { $0.startTimeSeconds < $1.startTimeSeconds }
            .map { segment in
                let slot = slots[segment.speakerId] ?? slots.count
                slots[segment.speakerId] = slot
                return SpeakerSpan(
                    speaker: slot, start: Double(segment.startTimeSeconds), end: Double(segment.endTimeSeconds))
            }
        return SpeakerWindow(start: 0, end: Double(samples.count) / 16_000, spans: spans)
    }
}

/// `speakers --pcm <file> [--pipeline streaming|offline] [--reference <speakers.json>] [--collar <seconds>]`:
/// a development command. It reports who speaks in a plain track file and, with a reference, the
/// diarization error rate against it.
func speakersOfFile(_ args: Arguments, emitter: Emitter) async -> Int32 {
    let pipeline = args["pipeline"] ?? "streaming"
    guard let path = args["pcm"], ["streaming", "offline"].contains(pipeline) else {
        emitter.emit(Events.Failure(code: "bad_arguments", message: "usage: speakers --pcm <file> [--pipeline streaming|offline] [--reference <speakers.json>] [--collar <seconds>]", fatal: true))
        return 2
    }
    struct Reference: Decodable {
        let speaker: String
        let start: Double
        let end: Double
    }
    do {
        let samples = try readTrack(path, key: nil, emitter: emitter)
        let reference = try args["reference"].map {
            try JSONDecoder().decode([Reference].self, from: Data(contentsOf: URL(fileURLWithPath: $0)))
        }
        var windows: [SpeakerWindow] = []
        if pipeline == "offline" {
            let window = try await OfflineSpeakers.window(samples)
            emitter.emit(Events.Speakers(track: "system", window: window))
            windows = [window]
        } else {
            let tracker = SpeakerTracker(track: "system", emitter: emitter)
            let run = Task { await tracker.run() }
            for start in stride(from: 0, to: samples.count, by: 1_600) {
                tracker.feed(Array(samples[start..<min(start + 1_600, samples.count)]))
            }
            tracker.endInput()
            windows = await run.value
        }
        if let reference {
            let result = DiarizationDER.compute(
                ref: reference.map { DERSpeakerSegment(speaker: $0.speaker, start: $0.start, end: $0.end) },
                hyp: windows.flatMap(\.spans).map { DERSpeakerSegment(speaker: String($0.speaker), start: $0.start, end: $0.end) },
                collar: Double(args["collar"] ?? "0.25") ?? 0.25)
            var slots: [String: Int] = [:]
            for (slot, speaker) in result.mapping { slots[speaker] = Int(slot) }
            emitter.emit(Events.DiarizationError(
                der: result.der, miss: result.miss, falseAlarm: result.falseAlarm, confusion: result.confusion,
                referenceSpeechS: result.totalRefSpeech, speakers: slots))
        }
        return 0
    } catch {
        emitter.emit(Events.Failure(code: "speakers_failed", message: "\(error)", fatal: true))
        return 1
    }
}
