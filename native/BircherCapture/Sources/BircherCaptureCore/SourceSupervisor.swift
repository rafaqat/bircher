import Foundation

/// A chunk of 16 kHz mono audio and the host time of its first input frame.
public typealias ChunkHandler = (_ samples: [Float], _ hostTime: UInt64) -> Void

/// The audio source of one track. `SourceSupervisor` starts it, and restarts it with `stop` and `start`.
public protocol CaptureSource: AnyObject {
    /// Opens the device and delivers its audio to `handler` until `stop`. Throws when no device opens.
    func start(_ handler: @escaping ChunkHandler) throws
    /// Stops the device. A callback that already runs can still deliver. Does nothing on a source that does
    /// not run.
    func stop()
    /// The source calls this, from any thread, when its device changed and it must restart. The argument says
    /// what changed, for the log.
    var onDeviceChange: ((String) -> Void)? { get set }
}

/// Runs the source of one track by the rules of "Device changes and sleep" in docs/capture-protocol.md. It
/// restarts the source when its device changes or when it delivers nothing for 2 s, tries again while a
/// restart fails, reports a lost track once, and keeps the source stopped across a sleep.
public final class SourceSupervisor: @unchecked Sendable {
    public typealias Deliver = (_ samples: [Float], _ hostTime: UInt64, _ afterRestart: Bool) -> Void

    private enum Mode {
        /// Before the first start, or the first start failed. The track has no source.
        case idle
        case running
        /// Stopped before a sleep. The audio is dropped and nothing restarts the source until the wake.
        case asleep
        case stopped
    }

    public let track: String
    private let source: CaptureSource
    private let now: () -> Double
    private let emitter: Emitter
    private let log: (String) -> Void
    private let deliver: Deliver
    private let watchInterval: Double?
    /// Every start and stop of the source runs here, so a device change, the watchdog and a sleep never
    /// overlap.
    private let queue: DispatchQueue
    /// Guards `mode` and `watchdog`. The audio thread and the queue both use them.
    private let lock = NSLock()
    private var mode = Mode.idle
    private var watchdog = SourceWatchdog()
    private var timer: DispatchSourceTimer?

    /// `now` is the session clock. `watchInterval` is how often the supervisor looks for a quiet source. Nil
    /// leaves that to the caller of `restartIfQuiet`.
    public init(
        track: String, source: CaptureSource, now: @escaping () -> Double, emitter: Emitter,
        log: @escaping (String) -> Void, deliver: @escaping Deliver, watchInterval: Double? = 0.1
    ) {
        self.track = track
        self.source = source
        self.now = now
        self.emitter = emitter
        self.log = log
        self.deliver = deliver
        self.watchInterval = watchInterval
        queue = DispatchQueue(label: "bircher.source.\(track)")
    }

    /// Throws when the source does not open. The track then has no audio, and nothing tries again.
    public func start() throws {
        try queue.sync {
            source.onDeviceChange = { [weak self] reason in
                self?.queue.async { self?.restart(because: reason) }
            }
            lock.withLock { mode = .running }
            do {
                try source.start(receive)
            } catch {
                lock.withLock { mode = .idle }
                throw error
            }
            guard let watchInterval else { return }
            let timer = DispatchSource.makeTimerSource(queue: queue)
            timer.schedule(deadline: .now() + watchInterval, repeating: watchInterval)
            timer.setEventHandler { [weak self] in self?.restartIfQuiet() }
            timer.resume()
            self.timer = timer
        }
    }

    /// True from a restart to the first audio after it.
    public var awaitsRestart: Bool { lock.withLock { watchdog.awaitsAudioAfterRestart } }

    /// The source delivered all it has, as a replay file does at its end. A device never does.
    public func sourceEnded() {
        lock.withLock { watchdog.sourceEnded() }
    }

    /// Returns after the source stopped, so the caller can then allow the sleep.
    public func suspend() {
        queue.sync {
            let wasRunning = lock.withLock {
                guard mode == .running else { return false }
                mode = .asleep
                return true
            }
            if wasRunning { source.stop() }
        }
    }

    public func resume() {
        queue.async {
            let wasAsleep = self.lock.withLock {
                guard self.mode == .asleep else { return false }
                self.mode = .running
                return true
            }
            if wasAsleep { self.restart(because: "the Mac woke") }
        }
    }

    public func stop() {
        queue.sync {
            let wasIdle = lock.withLock {
                defer { mode = .stopped }
                return mode == .idle
            }
            timer?.cancel()
            if !wasIdle { source.stop() }
        }
    }

    /// Returns after every restart that was asked for is done.
    func drain() {
        queue.sync {}
    }

    func restartIfQuiet() {
        queue.async {
            let (due, limit) = self.lock.withLock { (self.watchdog.isRestartDue(at: self.now()), self.watchdog.limit) }
            if due { self.restart(because: "no audio for \(Int(limit)) s") }
        }
    }

    /// Called on the audio thread of the source.
    private func receive(_ samples: [Float], hostTime: UInt64) {
        let afterRestart = lock.withLock { mode == .running ? watchdog.audioArrived(at: now()) : nil }
        guard let afterRestart else { return }
        deliver(samples, hostTime, afterRestart)
    }

    private var lostAfter: Double { lock.withLock { watchdog.lostAfter } }

    private func restart(because reason: String) {
        guard lock.withLock({ mode == .running }) else { return }
        source.stop()
        // After the stop, so no audio of the old device takes the mark of the first audio after the restart.
        let (isRetry, quiet) = lock.withLock {
            let isRetry = watchdog.awaitsAudioAfterRestart
            watchdog.restarting(at: now())
            return (isRetry, watchdog.quietTooLong(at: now()))
        }
        // A lost source is tried again every 2 s for the rest of the meeting. Only the first try is logged.
        if !isRetry { log("\(track): \(reason), restarting the source") }
        let name = track == "mic" ? "The microphone" : "System audio"
        if quiet {
            log("\(track): no audio for \(Int(lostAfter)) s")
            emitter.emit(Events.Warning(
                code: "\(track)_lost", message: "\(name) gives no audio. Bircher tries again every 2 s."))
        }
        do {
            try source.start(receive)
        } catch {
            guard lock.withLock({ watchdog.restartFailed() }) else { return }
            log("\(track): the restart failed: \(error)")
            emitter.emit(Events.Warning(
                code: "\(track)_lost",
                message: "\(name) stopped and does not start again. Bircher tries again every 2 s."))
        }
    }
}
