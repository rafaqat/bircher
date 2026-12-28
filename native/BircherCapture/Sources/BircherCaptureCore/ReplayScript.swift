/// What a replay source does next: where it is in its file, in frames of the file, and which fault fires
/// there. The source asks `step` before each chunk and calls `start` whenever something starts it again.
public struct ReplayScript: Sendable {
    public enum Step: Equatable, Sendable {
        /// Deliver audio from `position`, at most up to this frame. Nil is the end of the file.
        case deliver(untilFrame: Int?)
        /// Stop delivering until the next start. With `announce`, report a device change first, as a device
        /// does. Without it, only the watchdog notices.
        case halt(announce: Bool)
    }

    private enum Phase: Sendable {
        case fresh
        case delivering
        /// A change fired. The next start continues after the lost audio.
        case changed(resumeFrame: Int)
        case stalled
        case dead
    }

    public let frameRate: Double
    public private(set) var position = 0
    /// The rate at which the simulated device delivers its buffers. Nil is the rate of the file.
    public private(set) var rate: Double?
    private var pending: ArraySlice<ReplayFault>
    private var phase = Phase.fresh

    /// `faults` in time order, as `ReplayFault.parse` returns them.
    public init(faults: [ReplayFault], frameRate: Double) {
        self.pending = faults[...]
        self.frameRate = frameRate
    }

    /// The source starts at session time `sessionNow`. False when the start fails.
    public mutating func start(sessionNow: Double) -> Bool {
        switch phase {
        case .dead: return false
        case .fresh: break
        case .changed(let resumeFrame): position = resumeFrame
        // A device does not keep the audio of the time in which it did not run. The file can be ahead of the
        // clock at a replay speed above 1, and the source never moves back in it.
        case .delivering, .stalled: position = max(position, frame(sessionNow))
        }
        phase = .delivering
        return true
    }

    public mutating func step() -> Step {
        guard case .delivering = phase else { return .halt(announce: false) }
        guard let fault = pending.first else { return .deliver(untilFrame: nil) }
        let faultFrame = frame(fault.at)
        guard position >= faultFrame else { return .deliver(untilFrame: faultFrame) }
        pending.removeFirst()
        switch fault.kind {
        case let .change(lost, rate):
            phase = .changed(resumeFrame: position + frame(lost))
            self.rate = rate ?? self.rate
            return .halt(announce: true)
        case .stall:
            phase = .stalled
        case .dead:
            phase = .dead
        }
        return .halt(announce: false)
    }

    public mutating func delivered(frames: Int) {
        position += frames
    }

    private func frame(_ seconds: Double) -> Int { Int((seconds * frameRate).rounded()) }
}
