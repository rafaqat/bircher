public enum GapReason: String, Codable, Sendable {
    case deviceChange = "device_change"
    case dropout
    case unavailable
    case paused
    case `private`
}

public struct Gap: Equatable, Sendable {
    public let start: Double
    public let end: Double
    public let reason: GapReason
}

/// Where one chunk of captured audio lands on the shared session timeline.
public struct Placement: Equatable, Sendable {
    /// Zero samples to write before the chunk, so the file offset stays equal to the session time.
    public var padFrames: Int
    /// Samples to drop from the head of the chunk because the track already ran ahead of the clock.
    public var dropFrames: Int
    public var gap: Gap?
}

/// Keeps one track's file position equal to its position on the shared clock.
///
/// Device clocks drift and devices disappear, so sample counting alone lets the two tracks slide apart.
/// Each chunk is placed by its host time: a hole becomes zero padding plus a reported gap, and an overlap
/// trims the chunk head. Jitter below `toleranceFrames` is ignored.
public struct TrackTimeline: Sendable {
    public let sampleRate: Double
    public let toleranceFrames: Int
    /// The first audio after a restart is placed by its host time, not by sample counting: the restart lost
    /// audio, so a hole this long is real and is a `device_change` gap.
    public let restartGapFrames: Int
    /// The first chunk of a track usually arrives a little after the origin. Do not report that as a gap.
    public let leadingGraceSeconds: Double
    public private(set) var writtenFrames = 0

    public init(
        sampleRate: Double = 16_000, toleranceSeconds: Double = 0.15, restartGapSeconds: Double = 0.01,
        leadingGraceSeconds: Double = 1.0
    ) {
        self.sampleRate = sampleRate
        self.toleranceFrames = Int(toleranceSeconds * sampleRate)
        self.restartGapFrames = Int(restartGapSeconds * sampleRate)
        self.leadingGraceSeconds = leadingGraceSeconds
    }

    public var writtenSeconds: Double { Double(writtenFrames) / sampleRate }

    public mutating func place(startSeconds: Double, frames: Int, afterRestart: Bool = false) -> Placement {
        let expected = Int((max(0, startSeconds) * sampleRate).rounded())
        let drift = expected - writtenFrames
        var placement = Placement(padFrames: 0, dropFrames: 0, gap: nil)
        let isLeading = writtenFrames == 0
        let isRestartHole = afterRestart && drift >= restartGapFrames

        if drift > toleranceFrames || isRestartHole {
            placement.padFrames = drift
            if !isLeading || Double(drift) / sampleRate >= leadingGraceSeconds {
                placement.gap = Gap(
                    start: Double(writtenFrames) / sampleRate,
                    end: Double(expected) / sampleRate,
                    reason: isLeading ? .unavailable : afterRestart ? .deviceChange : .dropout
                )
            }
        } else if drift < -toleranceFrames {
            placement.dropFrames = min(-drift, frames)
        }

        writtenFrames += placement.padFrames + frames - placement.dropFrames
        return placement
    }

    /// The gap from the end of the track's audio to the stop. The file gets no zeros for it.
    public func trailingGap(stopSeconds: Double, awaitingRestart: Bool) -> Gap? {
        guard stopSeconds - writtenSeconds > Double(toleranceFrames) / sampleRate else { return nil }
        let reason: GapReason = writtenFrames == 0 ? .unavailable : awaitingRestart ? .deviceChange : .dropout
        return Gap(start: writtenSeconds, end: stopSeconds, reason: reason)
    }
}
