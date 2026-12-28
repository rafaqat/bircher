/// One sleep of the Mac during a recording.
public struct SystemSleep: Equatable, Sendable {
    /// Session time at which the Mac was told to sleep.
    public let t: Double
    /// How long the session clock stood still.
    public let sleptS: Double
    /// True when the sleep was too long to continue the recording.
    public let ended: Bool

    public init(t: Double, sleptS: Double, ended: Bool) {
        self.t = t
        self.sleptS = sleptS
        self.ended = ended
    }
}

/// Measures each sleep from the notice before it to the wake. The session clock stops during a sleep and the
/// continuous clock does not, so the sleep is the time by which the continuous clock ran ahead.
public struct SleepTracker: Sendable {
    /// A Mac that slept longer than this does not continue the recording when it wakes.
    public let endLimit: Double
    private var asleepSince: (sessionTime: Double, continuousTime: Double)?

    public init(endLimit: Double = 300) {
        self.endLimit = endLimit
    }

    public var isAsleep: Bool { asleepSince != nil }

    public mutating func willSleep(sessionTime: Double, continuousTime: Double) {
        guard asleepSince == nil else { return }
        asleepSince = (sessionTime, continuousTime)
    }

    /// Nil when no sleep notice came before this wake.
    public mutating func didWake(sessionTime: Double, continuousTime: Double) -> SystemSleep? {
        guard let since = asleepSince else { return nil }
        asleepSince = nil
        let slept = max(0, (continuousTime - since.continuousTime) - (sessionTime - since.sessionTime))
        return SystemSleep(t: since.sessionTime, sleptS: slept, ended: slept > endLimit)
    }
}
