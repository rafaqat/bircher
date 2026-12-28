import AppKit
import AVFoundation
import CoreAudio
import CryptoKit
import FluidAudio
import Foundation
import BircherCaptureCore

struct Arguments {
    let command: String
    private let options: [String: String]

    init(_ argv: [String]) {
        command = argv.first ?? ""
        var options: [String: String] = [:]
        var index = 1
        while index < argv.count {
            let key = argv[index]
            if key.hasPrefix("--") {
                // An option at the end has an empty value, so it fails as a bad value and is not dropped.
                options[String(key.dropFirst(2))] = index + 1 < argv.count ? argv[index + 1] : ""
                index += 2
            } else {
                index += 1
            }
        }
        self.options = options
    }

    subscript(_ name: String) -> String? { options[name] }
}

/// Reads the stdin commands after the key command. Fires once on `{"cmd":"stop"}`, stdin EOF, SIGINT, SIGTERM
/// or `end`, and hands pause and resume to `pauses`.
final class StopSignal {
    private let stream: AsyncStream<Double?>
    private let continuation: AsyncStream<Double?>.Continuation
    private var sources: [DispatchSourceSignal] = []

    init(pauses: PauseController) {
        (stream, continuation) = AsyncStream<Double?>.makeStream()
        let continuation = continuation
        Thread.detachNewThread {
            reading: while let line = readLine() {
                switch CaptureCommand(line: line) {
                case .stop: break reading
                case let .pause(reason): pauses.pause(reason)
                case .resume: pauses.resume()
                case nil: Log.info("ignored a stdin line that is not a stop, pause or resume command")
                }
            }
            continuation.yield(nil)
        }
        for signalNumber in [SIGINT, SIGTERM] {
            signal(signalNumber, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: signalNumber)
            source.setEventHandler { continuation.yield(nil) }
            source.resume()
            sources.append(source)
        }
    }

    /// Stops the recording as if the stop had come at session time `time`.
    func end(at time: Double) { continuation.yield(time) }

    /// The session time at which the recording must count as stopped. Nil is now.
    func wait() async -> Double? {
        var iterator = stream.makeAsyncIterator()
        return await iterator.next() ?? nil
    }
}

func micAuthorization() -> String {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {
    case .authorized: "granted"
    case .denied: "denied"
    case .restricted: "restricted"
    case .notDetermined: "not_determined"
    @unknown default: "unknown"
    }
}

/// Reads the key command, the first stdin line. Nil after it emitted the fatal error `bad_key`.
/// `readLine` keeps the rest of stdin buffered for `StopSignal`, which reads the same stream.
func readAudioKey(emitter: Emitter) -> SymmetricKey? {
    guard let line = readLine() else {
        emitter.emit(Events.Failure(code: "bad_key", message: "stdin closed before the key command", fatal: true))
        return nil
    }
    guard let key = SealedAudio.key(fromCommandLine: line) else {
        emitter.emit(Events.Failure(
            code: "bad_key", message: "the first stdin line is not a key command with 64 hex digits", fatal: true))
        return nil
    }
    return key
}

/// Nil after it emitted the fatal error `bad_arguments` or `bad_key`. `--audio none` with `--key stdin`
/// fails before the sidecar reads stdin.
func audioDestination(_ args: Arguments, emitter: Emitter) -> AudioDestination? {
    if let audio = args["audio"] {
        guard audio == "none", args["key"] != "stdin" else {
            let message = audio == "none" ? "--audio none cannot seal audio, drop --key stdin" : "--audio accepts only none"
            emitter.emit(Events.Failure(code: "bad_arguments", message: message, fatal: true))
            return nil
        }
        return AudioDestination.none
    }
    let directory = URL(fileURLWithPath: args["out"] ?? ".", isDirectory: true).standardizedFileURL
    switch args["key"] {
    case "stdin":
        guard let key = readAudioKey(emitter: emitter) else { return nil }
        return .sealed(directory: directory, key: key)
    case "none":
        return .plain(directory: directory)
    default:
        emitter.emit(Events.Failure(code: "bad_arguments", message: "record needs --key stdin, --key none or --audio none", fatal: true))
        return nil
    }
}

/// Keeps the Mac out of idle sleep until `stop` on the result. Across a real sleep it holds the sources
/// stopped, and it ends the recording at the sleep when the sleep was too long.
func watchPower(clock: SessionClock, supervisors: [SourceSupervisor], emitter: Emitter, stop: StopSignal) -> PowerMonitor {
    let sleeps = LockedValue(SleepTracker())
    let power = PowerMonitor(
        willSleep: {
            sleeps.update { $0.willSleep(sessionTime: clock.now, continuousTime: clock.continuousNow) }
            supervisors.forEach { $0.suspend() }
        },
        didWake: {
            let woke = sleeps.update { $0.didWake(sessionTime: clock.now, continuousTime: clock.continuousNow) }
            guard let sleep = woke else { return }
            Log.info("the Mac slept for \(String(format: "%.1f", sleep.sleptS)) s at \(String(format: "%.2f", sleep.t)) s")
            emitter.emit(Events.Sleep(sleep))
            if sleep.ended {
                // The sources stay stopped, so no audio from after the wake exists.
                stop.end(at: sleep.t)
            } else {
                supervisors.forEach { $0.resume() }
            }
        })
    power.start()
    return power
}

func record(_ args: Arguments, emitter: Emitter) async -> Int32 {
    let tracks = (args["tracks"] ?? "mic,system").split(separator: ",").map(String.init)
    guard let model = ModelChoice(rawValue: args["model"] ?? "ultra") else {
        emitter.emit(Events.Failure(code: "bad_arguments", message: "unknown --model", fatal: true))
        return 2
    }
    guard let scope = CaptureScope(systemApps: args["system-apps"]) else {
        emitter.emit(Events.Failure(
            code: "bad_arguments",
            message: "--system-apps takes 1 to \(CaptureScope.maxApps) bundle IDs with commas between them. A bundle ID has 1 to 255 characters from A-Z, a-z, 0-9, . and -, and does not start with - or .",
            fatal: true))
        return 2
    }
    var faults: [String: [ReplayFault]] = [:]
    if let list = args["replay-fault"] {
        switch ReplayFault.parse(list, replayTracks: Set(tracks.filter { args["replay-\($0)"] != nil })) {
        case .success(let parsed): faults = parsed
        case .failure(let invalid):
            emitter.emit(Events.Failure(code: "bad_arguments", message: "--replay-fault: \(invalid)", fatal: true))
            return 2
        }
    }
    guard let destination = audioDestination(args, emitter: emitter) else { return 2 }
    if let directory = destination.directory {
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        } catch {
            emitter.emit(Events.Failure(code: "bad_arguments", message: "cannot create \(directory.path): \(error)", fatal: true))
            return 2
        }
    }

    if tracks.contains("mic"), args["replay-mic"] == nil {
        if AVCaptureDevice.authorizationStatus(for: .audio) == .notDetermined {
            _ = await AVCaptureDevice.requestAccess(for: .audio)
        }
        if AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
            emitter.emit(Events.Failure(
                code: "mic_permission_denied",
                message: "Microphone access is \(micAuthorization()). Allow it in System Settings > Privacy & Security > Microphone.",
                fatal: true))
            emitter.emit(Events.Stopped(durationS: 0, files: [:]))
            return 3
        }
    }

    let chunkSeconds = min(max(Double(args["asr-chunk"] ?? "4") ?? 4, 1), 11)
    let clock = SessionClock()
    let pauses = PauseController(tracks: tracks, clock: clock, emitter: emitter)
    let startedAtUnixMs = Int64(Date().timeIntervalSince1970 * 1000)
    let pipelines: [TrackPipeline]
    do {
        pipelines = try tracks.map {
            try TrackPipeline(track: $0, destination: destination, clock: clock, pauses: pauses, emitter: emitter)
        }
    } catch {
        emitter.emit(Events.Failure(code: "io_error", message: "\(error)", fatal: true))
        return 4
    }

    if let directory = destination.directory {
        var manifest: [String: Any] = [
            "format": "s16le", "sampleRate": 16_000, "channels": 1,
            "startedAtUnixMs": startedAtUnixMs, "tracks": tracks, "model": model.displayName,
        ]
        if case .sealed = destination { manifest["encryption"] = SealedAudio.formatName }
        try? JSONSerialization.data(withJSONObject: manifest, options: [.prettyPrinted, .sortedKeys])
            .write(to: directory.appendingPathComponent("capture.json"))
    }

    // Speaker spans have no use without words, so they also stop with `--model none`.
    let speakerTracks = model.version != nil && args["speakers"] != "off" ? tracks.filter { $0 == "system" } : []
    emitter.emit(Events.Started(
        startedAtUnixMs: startedAtUnixMs, sampleRate: 16_000, tracks: tracks,
        model: model.displayName, audioDir: destination.directory?.path ?? "", speakers: speakerTracks))
    // After `started`, so a pause sent early never comes out before it. Earlier lines wait in the stdin buffer.
    let stop = StopSignal(pauses: pauses)

    // The watcher reports the scope also when a replay file stands in for the tap.
    let system = SystemSource()
    let scopeWatcher = tracks.contains("system") ? ScopeWatcher(scope: scope, emitter: emitter) : nil
    scopeWatcher?.start(onTapChange: system.setProcesses)

    var tasks: [Task<Void, Never>] = []
    var endInputs: [() -> Void] = []
    var echo: EchoCanceller?
    if let version = model.version {
        let models = Task { try await ModelChoice.load(version, emitter: emitter) }
        Task {
            if (try? await models.value) != nil {
                emitter.emit(Events.Model(state: "ready", name: model.displayName))
            }
        }
        let cancelEcho = args["echo-cancel"] != "off" && tracks.contains("system")
        for pipeline in pipelines {
            let transcriber = TrackTranscriber(track: pipeline.track, emitter: emitter, chunkSeconds: chunkSeconds)
            tasks.append(Task { await transcriber.run(models: models) })
            if pipeline.track == "mic", cancelEcho {
                let canceller = EchoCanceller(warn: { emitter.emit(EchoModel.warning($0)) })
                Task {
                    do {
                        canceller.use(try await EchoModel.load())
                    } catch {
                        emitter.emit(EchoModel.warning("cannot load the echo cancellation model: \(error)"))
                    }
                }
                tasks.append(Task {
                    await canceller.run(output: transcriber.feed)
                    transcriber.endInput()
                })
                pipeline.consumers.append(canceller.addMic)
                endInputs.append(canceller.endInput)
                echo = canceller
            } else {
                pipeline.consumers.append(transcriber.feed)
                endInputs.append(transcriber.endInput)
            }
        }
        if let echo, let system = pipelines.first(where: { $0.track == "system" }) {
            system.consumers.append(echo.addReference)
        }
        for system in pipelines where speakerTracks.contains(system.track) {
            let tracker = SpeakerTracker(track: system.track, emitter: emitter)
            tasks.append(Task { await tracker.run() })
            system.consumers.append(tracker.feed)
            endInputs.append(tracker.endInput)
        }
    }

    let speed = Double(args["replay-speed"] ?? "1") ?? 1
    var started: [String: SourceSupervisor] = [:]
    for pipeline in pipelines {
        do {
            let source: CaptureSource
            var replay: ReplaySource?
            if let file = args["replay-\(pipeline.track)"] {
                replay = ReplaySource(
                    url: URL(fileURLWithPath: file), speed: speed, clock: clock, faults: faults[pipeline.track] ?? [])
                source = replay!
            } else {
                switch pipeline.track {
                case "mic": source = MicSource()
                case "system": source = system
                default: throw CoreAudioError(operation: "unknown track \(pipeline.track)", status: -1)
                }
            }
            let supervisor = SourceSupervisor(
                track: pipeline.track, source: source, now: { clock.now }, emitter: emitter, log: Log.info,
                deliver: pipeline.ingest)
            replay?.onEnd = supervisor.sourceEnded
            try supervisor.start()
            started[pipeline.track] = supervisor
        } catch {
            emitter.emit(Events.Failure(code: "\(pipeline.track)_unavailable", message: "\(error)", fatal: false))
            if pipeline.track == "system" { echo?.endReference() }
        }
    }
    let supervisors = started
    let power = watchPower(clock: clock, supervisors: Array(supervisors.values), emitter: emitter, stop: stop)

    let warned = LockedValue<Set<String>>([])
    let levelTimer = DispatchSource.makeTimerSource(queue: DispatchQueue(label: "bircher.levels"))
    levelTimer.schedule(deadline: .now() + 0.1, repeating: 0.1)
    levelTimer.setEventHandler {
        let t = clock.now
        emitter.emit(Events.Level(t: t, levels: Dictionary(uniqueKeysWithValues: pipelines.map { ($0.track, $0.currentLevel) })))
        guard pauses.unpausedSeconds(upTo: t) > 15 else { return }
        for pipeline in pipelines where !pipeline.hasHeardSignal && !warned.get().contains(pipeline.track) {
            warned.set(warned.get().union([pipeline.track]))
            emitter.emit(pipeline.track == "system"
                ? Events.Warning(code: "system_audio_silent", message: "System audio has been digital silence for 15 s. Nothing is playing, or System Audio Recording permission is missing.")
                : Events.Warning(code: "mic_silent", message: "The microphone has been digital silence for 15 s."))
        }
    }
    levelTimer.resume()

    let stopTime = await stop.wait()
    // First, so a wake during the stop cannot start a source again.
    power.stop()
    let duration = pauses.stop(at: stopTime)
    Log.info("stopping at \(String(format: "%.2f", duration)) s")
    levelTimer.cancel()
    // Before the tap stops, so no change of the processes reaches a tap that is gone.
    scopeWatcher?.stop()
    supervisors.values.forEach { $0.stop() }
    for pipeline in pipelines {
        pipeline.finish(stoppedAt: duration, awaitingRestart: supervisors[pipeline.track]?.awaitsRestart ?? false)
    }
    endInputs.forEach { $0() }
    for task in tasks { await task.value }

    emitter.emit(Events.Stopped(
        durationS: duration,
        files: Dictionary(uniqueKeysWithValues: pipelines.compactMap { pipeline in pipeline.writer.map { (pipeline.track, $0.url.path) } })))
    return 0
}

/// Reads a track file for `transcribe` and warns when a sealed file ends in damage.
func readTrack(_ path: String, key: SymmetricKey?, emitter: Emitter) throws -> [Float] {
    let audio = try PcmWriter.read(URL(fileURLWithPath: path), key: key)
    if audio.damaged {
        let seconds = String(format: "%.2f", Double(audio.samples.count) / 16_000)
        emitter.emit(Events.Warning(
            code: "audio_damaged",
            message: "\(path) ends in an incomplete or corrupt chunk after \(seconds) s of audio. The audio before the damage is transcribed."))
    }
    return audio.samples
}

func transcribeFile(_ args: Arguments, emitter: Emitter) async -> Int32 {
    guard let path = args["pcm"], let track = args["track"],
          let version = ModelChoice(rawValue: args["model"] ?? "ultra")?.version,
          args["key"] == nil || args["key"] == "stdin",
          args["speakers"] == nil || args["speakers"] == "on"
    else {
        emitter.emit(Events.Failure(code: "bad_arguments", message: "usage: transcribe --pcm <file> --track mic|system [--reference <system file>] [--speakers on] [--key stdin] [--model ultra|v3]", fatal: true))
        return 2
    }
    var key: SymmetricKey?
    if args["key"] == "stdin" {
        guard let audioKey = readAudioKey(emitter: emitter) else { return 2 }
        key = audioKey
    }
    do {
        var samples = try readTrack(path, key: key, emitter: emitter)
        if let reference = args["reference"] {
            samples = await EchoModel.clean(
                samples, reference: try readTrack(reference, key: key, emitter: emitter), emitter: emitter)
        }
        if args["speakers"] == "on" {
            let tracker = SpeakerTracker(track: track, emitter: emitter)
            let run = Task { await tracker.run() }
            for start in stride(from: 0, to: samples.count, by: 16_000) {
                tracker.feed(Array(samples[start..<min(start + 16_000, samples.count)]))
            }
            tracker.endInput()
            _ = await run.value
        }
        let models = try await ModelChoice.load(version, emitter: emitter)
        emitter.emit(Events.Model(state: "ready", name: args["model"] ?? "parakeet-ultra"))
        let manager = AsrManager(config: .default)
        try await manager.loadModels(models)
        var words = WordDelta(committed: [], provisional: [])
        if samples.count >= 16_000 / 2 {
            var state = TdtDecoderState.make(decoderLayers: await manager.decoderLayerCount)
            let result = try await manager.transcribe(samples, decoderState: &state)
            let tokens = (result.tokenTimings ?? []).map {
                Token(piece: $0.token, start: $0.startTime, end: $0.endTime, confidence: $0.confidence)
            }
            var committer = WordCommitter()
            words = committer.apply(retained: 0, stable: tokens.count, newTokens: tokens, terminal: true)
        }
        emitter.emit(Events.Words(track: track, delta: words))
        emitter.emit(Events.Stopped(durationS: Double(samples.count) / 16_000, files: [track: path]))
        return 0
    } catch {
        emitter.emit(Events.Failure(
            code: error is UnreadableAudio ? "audio_unreadable" : "transcribe_failed", message: "\(error)", fatal: true))
        emitter.emit(Events.Stopped(durationS: 0, files: [:]))
        return 1
    }
}

/// `bircher-capture import`: converts an audio file to the system track file of a meeting, so that
/// `transcribe` reads it like a recording. An audio file of a meeting holds all its speakers in one track,
/// as the system track does. It opens no device.
func importFile(_ args: Arguments, emitter: Emitter) -> Int32 {
    guard let path = args["file"], let out = args["out"], let keyChoice = args["key"],
          keyChoice == "stdin" || keyChoice == "none"
    else {
        emitter.emit(Events.Failure(
            code: "bad_arguments", message: "usage: import --file <audio file> --out <dir> --key stdin|none", fatal: true))
        return 2
    }
    var key: SymmetricKey?
    if keyChoice == "stdin" {
        guard let audioKey = readAudioKey(emitter: emitter) else { return 2 }
        key = audioKey
    }
    let unreadable = { (reason: String) -> Int32 in
        emitter.emit(Events.Failure(code: "audio_unreadable", message: reason, fatal: true))
        emitter.emit(Events.Stopped(durationS: 0, files: [:]))
        return 4
    }
    guard let file = try? AVAudioFile(forReading: URL(fileURLWithPath: path)) else {
        return unreadable("macOS cannot read this file as audio")
    }
    let format = file.processingFormat
    let writer: PcmWriter
    do {
        let directory = URL(fileURLWithPath: out, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        writer = try PcmWriter(directory: directory, track: "system", key: key)
    } catch {
        emitter.emit(Events.Failure(code: "io_error", message: "\(error)", fatal: true))
        return 4
    }
    let resampler = Resampler()
    var samples = 0
    // One second for each read, so a long file does not have to be in memory.
    while file.framePosition < file.length,
          let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(format.sampleRate)),
          (try? file.read(into: buffer)) != nil, buffer.frameLength > 0 {
        let converted = resampler.convert(buffer)
        writer.write(converted)
        samples += converted.count
    }
    // The converter keeps the end of a file with another sample rate (50 ms of a 48 kHz file). Silence after
    // the file moves that end out, and the track gets the length of the file.
    let expected = Int((Double(file.length) / format.sampleRate * 16_000).rounded())
    if file.framePosition >= file.length, samples < expected,
       let silence = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(format.sampleRate / 4)) {
        silence.frameLength = silence.frameCapacity
        let end = resampler.convert(silence).prefix(expected - samples)
        writer.write(end)
        samples += end.count
    }
    writer.close()
    // A read that fails in the middle must not look like the end of the audio.
    guard file.framePosition >= file.length, samples > 0 else {
        try? FileManager.default.removeItem(at: writer.url)
        let at = String(format: "%.1f", Double(file.framePosition) / format.sampleRate)
        return unreadable(samples == 0 ? "the file has no audio" : "the audio cannot be read after \(at) s")
    }
    emitter.emit(Events.Stopped(durationS: Double(samples) / 16_000, files: ["system": writer.url.path]))
    return 0
}

/// The parent Bircher app, release or dev, and this program. The sidecar never taps them, so `apps` does not
/// offer them.
let hiddenBundleIDs = Set(CallerRule.appIdentifiers + [Bundle.main.bundleIdentifier].compactMap { $0 })

func listApps(emitter: Emitter) -> Int32 {
    var objects: [AudioObjectID] = []
    do {
        objects = try AudioProcessSnapshot.objects()
    } catch {
        Log.info("apps: \(error). The list holds only the regular apps.")
    }
    var snapshot = AudioProcessSnapshot(objects: objects)
    let regular = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }
    regular.forEach { snapshot.note($0) }
    emitter.emit(Events.Apps(
        regular: regular.compactMap(\.bundleIdentifier), processes: snapshot.processes, names: snapshot.names,
        ownPID: getpid(), hidden: hiddenBundleIDs))
    return 0
}

func checkEnvironment(emitter: Emitter) -> Int32 {
    var models: [String: String] = [:]
    for choice in [ModelChoice.ultra, .v3] {
        guard let version = choice.version else { continue }
        models[choice.displayName] = AsrModels.modelsExist(at: AsrModels.defaultCacheDirectory(for: version)) ? "cached" : "missing"
    }
    emitter.emit(Events.Check(
        mic: micAuthorization(),
        systemAudio: "unknown",
        defaultInput: MicSource().deviceName,
        defaultOutput: SystemSource().deviceName,
        models: models))
    return 0
}

@main
enum BircherCapture {
    static func main() async {
        var argv = Array(CommandLine.arguments.dropFirst())
        if let index = argv.firstIndex(of: "--disclaim") ?? (ProcessInfo.processInfo.environment["BIRCHER_CAPTURE_DISCLAIM"] == "1" ? -1 : nil) {
            if index >= 0 { argv.remove(at: index) }
            unsetenv("BIRCHER_CAPTURE_DISCLAIM")
            let code = Disclaim.relaunch(arguments: argv)
            if code >= 0 { exit(code) }
        }
        let args = Arguments(argv)
        let emitter = Emitter()
        // A sidecar inside the app has the permissions of the app: the microphone, the meeting audio, the
        // calendar and the folders. So each command that can use one runs only for the app
        // (docs/architecture.md, "Sidecar trust"). `check` uses none, and build-app.sh starts it to see
        // that macOS enforces the launch constraints.
        if args.command != "check", let reason = Caller.refusal() {
            emitter.emit(Events.Failure(code: "caller_refused", message: reason, fatal: true))
            exit(2)
        }
        let code: Int32
        switch args.command {
        case "record": code = await record(args, emitter: emitter)
        case "transcribe": code = await transcribeFile(args, emitter: emitter)
        case "import": code = importFile(args, emitter: emitter)
        case "speakers": code = await speakersOfFile(args, emitter: emitter)
        case "apps": code = listApps(emitter: emitter)
        case "calendar": code = await calendarNow(args, emitter: emitter)
        case "mic": code = await watchMic(emitter: emitter)
        case "check": code = checkEnvironment(emitter: emitter)
        default:
            Log.info("usage: bircher-capture record (--out <dir> --key stdin|none | --audio none) [--tracks mic,system] [--model ultra|v3|none] [--echo-cancel off] [--speakers off] [--system-apps <bundle id>,...] [--replay-mic <file>] [--replay-system <file>] [--replay-speed <x>] [--replay-fault <fault>,...] | transcribe --pcm <file> --track <t> [--reference <system file>] [--speakers on] [--key stdin] | import --file <audio file> --out <dir> --key stdin|none | speakers --pcm <file> [--pipeline streaming|offline] [--reference <speakers.json>] [--collar <seconds>] | apps | mic | calendar [--ask on] | check")
            code = 2
        }
        exit(code)
    }
}
