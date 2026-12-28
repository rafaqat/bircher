import AVFoundation
import CryptoKit
import FluidAudio
import Foundation
import BircherCaptureCore

enum Log {
    static func info(_ message: String) {
        FileHandle.standardError.write(Data("bircher-capture: \(message)\n".utf8))
    }
}

/// Host time (mach ticks) to seconds since the session origin.
struct SessionClock {
    let originHostTime: UInt64
    private let ticksToSeconds: Double

    init(originHostTime: UInt64 = mach_absolute_time()) {
        self.originHostTime = originHostTime
        var timebase = mach_timebase_info_data_t()
        mach_timebase_info(&timebase)
        ticksToSeconds = Double(timebase.numer) / Double(timebase.denom) / 1_000_000_000
    }

    func seconds(_ hostTime: UInt64) -> Double {
        hostTime >= originHostTime
            ? Double(hostTime - originHostTime) * ticksToSeconds
            : -Double(originHostTime - hostTime) * ticksToSeconds
    }

    var now: Double { seconds(mach_absolute_time()) }

    /// Seconds on the clock that also runs while the Mac sleeps. Its origin is not the session origin, so only
    /// differences mean something.
    var continuousNow: Double { Double(mach_continuous_time()) * ticksToSeconds }

    func hostTime(atSeconds seconds: Double) -> UInt64 {
        originHostTime + UInt64(max(0, seconds) / ticksToSeconds)
    }
}

/// One track file of 16 kHz mono s16le: `<track>.pcm` with no header, or `<track>.pcm.enc` sealed with the
/// audio key. Either way a crash leaves a readable file.
final class PcmWriter {
    let url: URL
    private let handle: FileHandle
    private var sealer: SealedAudio.Writer?

    init(directory: URL, track: String, key: SymmetricKey?) throws {
        url = directory.appendingPathComponent(key == nil ? "\(track).pcm" : "\(track).pcm.\(SealedAudio.fileExtension)")
        sealer = key.map(SealedAudio.Writer.init)
        FileManager.default.createFile(atPath: url.path, contents: nil)
        handle = try FileHandle(forWritingTo: url)
        if let header = sealer?.header { handle.write(header) }
    }

    func write<S: Sequence>(_ samples: S) where S.Element == Float {
        var data = Data()
        for sample in samples {
            var value = Int16(max(-1, min(1, sample)) * 32_767).littleEndian
            withUnsafeBytes(of: &value) { data.append(contentsOf: $0) }
        }
        guard let chunks = sealer?.seal(data) else {
            handle.write(data)
            return
        }
        chunks.forEach(handle.write)
    }

    func close() { try? handle.close() }

    /// `damaged` is true when a sealed file ends in damage. `samples` is then the audio before the damage.
    static func read(_ url: URL, key: SymmetricKey?) throws -> (samples: [Float], damaged: Bool) {
        let file = try Data(contentsOf: url)
        guard let key else { return (samples(file), false) }
        do {
            let opened = try SealedAudio.open(file, key: key)
            return (samples(opened.pcm), opened.damaged)
        } catch let reason as SealedAudio.Unreadable {
            throw UnreadableAudio(url: url, reason: reason)
        }
    }

    private static func samples(_ pcm: Data) -> [Float] {
        pcm.withUnsafeBytes { raw in
            raw.bindMemory(to: Int16.self).map { Float(Int16(littleEndian: $0)) / 32_767 }
        }
    }
}

/// Where `record` puts the audio, decided once from the arguments. `none` keeps it in memory only.
enum AudioDestination {
    case sealed(directory: URL, key: SymmetricKey)
    case plain(directory: URL)
    case none

    var directory: URL? {
        switch self {
        case .sealed(let directory, _), .plain(let directory): directory
        case .none: nil
        }
    }

    func makeWriter(track: String) throws -> PcmWriter? {
        switch self {
        case .sealed(let directory, let key): try PcmWriter(directory: directory, track: track, key: key)
        case .plain(let directory): try PcmWriter(directory: directory, track: track, key: nil)
        case .none: nil
        }
    }
}

/// A sealed track file that does not open with the audio key.
struct UnreadableAudio: Error, CustomStringConvertible {
    let url: URL
    let reason: SealedAudio.Unreadable

    var description: String {
        switch reason {
        case .notSealedAudio: "\(url.path) is not sealed audio"
        case .wrongKey: "\(url.path) does not open with the audio key"
        }
    }
}

enum ModelChoice: String {
    case ultra, v3, none

    var version: AsrModelVersion? {
        switch self {
        case .ultra: .ultra
        case .v3: .v3
        case .none: nil
        }
    }

    var displayName: String {
        switch self {
        case .ultra: "parakeet-ultra"
        case .v3: "parakeet-v3"
        case .none: "none"
        }
    }

    static func load(_ version: AsrModelVersion, emitter: Emitter) async throws -> AsrModels {
        emitter.emit(Events.Model(state: "loading"))
        let lastReported = LockedValue(-1.0)
        let models = try await AsrModels.downloadAndLoad(version: version) { progress in
            guard case .downloading = progress.phase else { return }
            let fraction = (progress.fractionCompleted * 100).rounded() / 100
            if lastReported.swap(fraction) != fraction {
                emitter.emit(Events.Model(state: "downloading", progress: fraction))
            }
        }
        return models
    }
}

final class LockedValue<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T
    init(_ value: T) { self.value = value }
    func get() -> T { lock.withLock { value } }
    func set(_ newValue: T) { lock.withLock { value = newValue } }
    /// Stores `newValue` and returns the previous value.
    func swap(_ newValue: T) -> T { lock.withLock { defer { value = newValue }; return value } }
    func update<R>(_ change: (inout T) -> R) -> R { lock.withLock { change(&value) } }
}

/// Streams one track into Parakeet and turns its strict token revisions into `words` events.
final class TrackTranscriber {
    let track: String
    private let source: AudioSource
    private let emitter: Emitter
    private let input: AsyncStream<[Float]>
    private let continuation: AsyncStream<[Float]>.Continuation
    private var committer = WordCommitter()
    private var lastProvisional: [Word] = []

    /// FluidAudio publishes one revision per chunk, so the chunk sets live latency (about chunk + right
    /// context). The assembled window must fit the model's 15 s input; spare seconds go to left context.
    static func config(chunkSeconds: Double) -> SlidingWindowAsrConfig {
        let right = 2.0
        return SlidingWindowAsrConfig(
            chunkSeconds: chunkSeconds,
            hypothesisChunkSeconds: 1.0,
            leftContextSeconds: 15.0 - chunkSeconds - right,
            rightContextSeconds: right,
            minContextForConfirmation: 10.0,
            confirmationThreshold: 0.80)
    }

    private let chunkSeconds: Double

    init(track: String, emitter: Emitter, chunkSeconds: Double) {
        self.track = track
        self.chunkSeconds = chunkSeconds
        self.source = track == "mic" ? .microphone : .system
        self.emitter = emitter
        (input, continuation) = AsyncStream<[Float]>.makeStream()
    }

    /// Samples fed before the model is ready wait in the stream, so the start of a meeting is never lost.
    func feed(_ samples: [Float]) { continuation.yield(samples) }

    func endInput() { continuation.finish() }

    func run(models: Task<AsrModels, Error>) async {
        do {
            let manager = SlidingWindowAsrManager(config: Self.config(chunkSeconds: chunkSeconds))
            try await manager.loadModels(try await models.value)
            let updates = await manager.tokenUpdates
            try await manager.startStreaming(source: source)
            let consumer = Task {
                for try await update in updates { self.handle(update) }
            }
            for await chunk in input {
                guard let buffer = Self.buffer(chunk) else { continue }
                await manager.streamAudio(buffer)
            }
            _ = try await manager.finish()
            try await consumer.value
        } catch {
            emitter.emit(Events.Failure(code: "asr_failed", message: "\(track): \(error)", fatal: false))
            for await _ in input {}
        }
    }

    private func handle(_ update: SlidingWindowTokenUpdate) {
        if ProcessInfo.processInfo.environment["BIRCHER_DEBUG_TOKENS"] == "1" {
            let r = update.revision
            Log.info("\(track) rev#\(r.ordinal) retained=\(r.retainedTokenCount) stable=\(r.stableTokenCount) new=\(update.tokens.count) center=\(Double(r.center.lowerBound) / 16000)-\(Double(r.center.upperBound) / 16000) terminal=\(r.isTerminal) pieces=\(update.tokens.map { "\($0.token)@\(String(format: "%.2f", $0.endTime))" })")
        }
        let tokens = update.tokens.map {
            Token(piece: $0.token, start: $0.startTime, end: $0.endTime, confidence: $0.confidence)
        }
        let delta = committer.apply(
            retained: update.revision.retainedTokenCount,
            stable: update.revision.stableTokenCount,
            newTokens: tokens,
            terminal: update.revision.isTerminal)
        guard !delta.committed.isEmpty || delta.provisional != lastProvisional else { return }
        lastProvisional = delta.provisional
        emitter.emit(Events.Words(track: track, delta: delta))
    }

    static func buffer(_ samples: [Float]) -> AVAudioPCMBuffer? {
        guard !samples.isEmpty,
              let buffer = AVAudioPCMBuffer(
                pcmFormat: Resampler.outputFormat, frameCapacity: AVAudioFrameCount(samples.count))
        else { return nil }
        buffer.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { buffer.floatChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
        return buffer
    }
}

/// The pause spans of one recording behind one lock: the stdin thread starts and ends spans, both track queues
/// silence their chunks by them, and the level timer reads whether a span is open and how long the recording
/// ran outside the spans.
final class PauseController: @unchecked Sendable {
    private let lock = NSLock()
    private var spans = PauseSpans()
    private let tracks: [String]
    private let clock: SessionClock
    private let emitter: Emitter

    init(tracks: [String], clock: SessionClock, emitter: Emitter) {
        self.tracks = tracks
        self.clock = clock
        self.emitter = emitter
    }

    var isPaused: Bool { lock.withLock { spans.isPaused } }

    /// The silence warnings count this time, so a span the user asked for never causes one.
    func unpausedSeconds(upTo t: Double) -> Double { lock.withLock { spans.unpausedSeconds(upTo: t) } }

    func pause(_ reason: PauseReason) { change { $0.pause(at: $1, reason: reason) } }

    func resume() { change { $0.resume(at: $1) } }

    /// Starts the stop and returns its session time: `time`, or now without one. The stdin thread can still
    /// read a pause or a resume after a signal stopped the recording. One lock orders that command and the
    /// stop, so it comes before the stop time or does nothing.
    func stop(at time: Double? = nil) -> Double { change(at: time) { $0.stop(at: $1) } }

    func silence(_ samples: [Float], start: Double, track: String) -> [Float] {
        lock.withLock {
            spans.silenced(samples, startSeconds: start, resumeGuard: PauseSpans.resumeGuard(track: track))
        }
    }

    /// The clock is read under the lock, so a chunk silenced before a span starts holds no audio from after it.
    @discardableResult
    private func change(at time: Double? = nil, _ step: (inout PauseSpans, Double) -> [PauseChange]) -> Double {
        lock.withLock {
            let now = time ?? clock.now
            for change in step(&spans, now) {
                switch change {
                case let .paused(t, reason): emitter.emit(Events.Pause(t: t, reason: reason))
                case let .resumed(t): emitter.emit(Events.Resume(t: t))
                case let .ended(span):
                    for track in tracks {
                        let gap = span.gap(resumeGuard: PauseSpans.resumeGuard(track: track))
                        emitter.emit(Events.GapEvent(track: track, gap: gap))
                    }
                }
            }
            return now
        }
    }
}

/// One track: silences the pause spans, places chunks on the shared timeline, writes the file when there is one,
/// hands the placed samples to its consumers, tracks the level.
final class TrackPipeline {
    let track: String
    let writer: PcmWriter?
    private let clock: SessionClock
    private let pauses: PauseController
    private let emitter: Emitter
    private let queue: DispatchQueue
    private var timeline = TrackTimeline()
    private let level = LockedValue<Float>(0)
    private let heardSignal = LockedValue(false)
    /// Read and written on `queue` only.
    private var finished = false
    /// Receive every placed sample, in file order, with or without a file. Set before the source starts.
    var consumers: [([Float]) -> Void] = []

    init(track: String, destination: AudioDestination, clock: SessionClock, pauses: PauseController, emitter: Emitter) throws {
        self.track = track
        self.clock = clock
        self.pauses = pauses
        self.emitter = emitter
        writer = try destination.makeWriter(track: track)
        queue = DispatchQueue(label: "bircher.track.\(track)")
    }

    var currentLevel: Float { pauses.isPaused ? 0 : level.get() }
    var hasHeardSignal: Bool { heardSignal.get() }

    /// Called from the audio thread. Copies are already made; all work moves off that thread.
    func ingest(_ samples: [Float], hostTime: UInt64, afterRestart: Bool) {
        let start = clock.seconds(hostTime)
        queue.async { self.place(samples, start: start, afterRestart: afterRestart) }
    }

    private func place(_ samples: [Float], start: Double, afterRestart: Bool) {
        guard !finished else { return }
        let samples = pauses.silence(samples, start: start, track: track)
        let placement = timeline.place(startSeconds: start, frames: samples.count, afterRestart: afterRestart)
        if let gap = placement.gap {
            emitter.emit(Events.GapEvent(track: track, gap: gap))
        }
        var remaining = placement.padFrames
        while remaining > 0 {
            let zeros = [Float](repeating: 0, count: min(remaining, 16_000))
            write(zeros)
            remaining -= zeros.count
        }
        let body = Array(samples.dropFirst(placement.dropFrames))
        guard !body.isEmpty else { return }
        write(body)
        var sumSquares: Float = 0
        var peak: Float = 0
        for sample in body {
            sumSquares += sample * sample
            peak = max(peak, abs(sample))
        }
        level.set((sumSquares / Float(body.count)).squareRoot())
        if peak > 0 { heardSignal.set(true) }
    }

    private func write(_ samples: [Float]) {
        writer?.write(samples)
        for consume in consumers { consume(samples) }
    }

    /// Waits until every chunk handed to `ingest` has been written, reports the gap from the end of the audio
    /// to the stop, then closes the file. A source can hand over one more chunk after its stop. That chunk is
    /// dropped: a write to the closed file aborts the process.
    func finish(stoppedAt stop: Double, awaitingRestart: Bool) {
        queue.sync {
            finished = true
            if let gap = timeline.trailingGap(stopSeconds: stop, awaitingRestart: awaitingRestart) {
                emitter.emit(Events.GapEvent(track: track, gap: gap))
            }
            writer?.close()
        }
    }
}
