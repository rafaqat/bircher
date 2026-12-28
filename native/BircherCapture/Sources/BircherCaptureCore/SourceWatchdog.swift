/// Decides when one track's source restarts and when the track counts as lost (docs/capture-protocol.md,
/// "Device changes and sleep"). Times are seconds on the session clock, which stops while the Mac sleeps.
public struct SourceWatchdog: Sendable {
    public let limit: Double
    /// A track with no audio for this long is lost, even when each restart starts without an error.
    public let lostAfter: Double
    /// The later of the last callback and the last restart. Nil until one of them happened: a track that
    /// never delivered audio and never restarted is not watched.
    private var lastActivity: Double?
    private var warnedLost = false
    /// The last callback, or the first restart of a track that never delivered audio.
    private var quietSince: Double?
    /// True from a restart to the next callback. The audio of that callback starts a `device_change` gap,
    /// and a stop before it ends the track with one.
    public private(set) var awaitsAudioAfterRestart = false

    public init(limit: Double = 2, lostAfter: Double = 6) {
        self.limit = limit
        self.lostAfter = lostAfter
    }

    /// A callback arrived. Digital silence counts. True for the first callback after a restart.
    public mutating func audioArrived(at now: Double) -> Bool {
        lastActivity = now
        quietSince = now
        warnedLost = false
        defer { awaitsAudioAfterRestart = false }
        return awaitsAudioAfterRestart
    }

    public func isRestartDue(at now: Double) -> Bool {
        guard let lastActivity else { return false }
        return now - lastActivity >= limit
    }

    /// A restart starts now, by the watchdog, because a device changed, or after a sleep. Call it before the
    /// source starts, so audio that arrives during the start is already marked.
    public mutating func restarting(at now: Double) {
        lastActivity = now
        if quietSince == nil { quietSince = now }
        awaitsAudioAfterRestart = true
    }

    /// The restart failed. True when the caller must emit the `<track>_lost` warning: the first failed restart
    /// since the track last delivered audio.
    public mutating func restartFailed() -> Bool {
        guard !warnedLost else { return false }
        warnedLost = true
        return true
    }

    /// True when the caller must emit the `<track>_lost` warning because the track had no audio for `lostAfter`,
    /// once per loss. It covers a restart that starts without an error and still brings no audio.
    public mutating func quietTooLong(at now: Double) -> Bool {
        guard !warnedLost, let quietSince, now - quietSince >= lostAfter else { return false }
        warnedLost = true
        return true
    }

    /// The source stopped on purpose: before a sleep, or at the end of a replay file. Nothing restarts it
    /// until it delivers or restarts again.
    public mutating func sourceEnded() {
        lastActivity = nil
    }
}
