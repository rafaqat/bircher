/// `paused` puts the recording on hold. `private` marks the span as off the record. Both silence the audio the
/// same way.
public enum PauseReason: String, Codable, Sendable {
    case paused
    case `private`
}

/// What a pause, resume or stop changed, in the order of the protocol events.
public enum PauseChange: Equatable, Sendable {
    case paused(at: Double, reason: PauseReason)
    case resumed(at: Double)
    /// A span ended. Each track gets the gap of this span for its resume guard.
    case ended(EndedSpan)
}

public struct EndedSpan: Equatable, Sendable {
    public let start: Double
    public let end: Double
    public let reason: PauseReason
    /// False when a pause with the other reason or the stop ended the span. Then no track has a resume guard.
    public let resumed: Bool

    /// The gap of a track that stays silent `resumeGuard` seconds after a resume.
    public func gap(resumeGuard: Double) -> Gap {
        let reason: GapReason = switch reason {
        case .paused: .paused
        case .private: .private
        }
        return Gap(start: start, end: resumed ? end + resumeGuard : end, reason: reason)
    }
}

/// The spans of one recording in which the user paused or went private, in session seconds. A span is closed
/// once it ends but stays here, because a device can deliver a chunk late with times inside it.
public struct PauseSpans: Sendable {
    public let sampleRate: Double
    private var open: (start: Double, reason: PauseReason)?
    private var ended: [EndedSpan] = []
    private var stopped = false

    public init(sampleRate: Double = 16_000) {
        self.sampleRate = sampleRate
    }

    /// The mic track stays silent this long after a resume, the system track not at all. A device stamps its
    /// audio late by its input latency (100 to 200 ms for a Bluetooth microphone), and the room echo of meeting
    /// audio from the span reaches the microphone after the span ends.
    public static func resumeGuard(track: String) -> Double { track == "mic" ? 0.5 : 0 }

    public var isPaused: Bool { open != nil }

    /// With the other reason, ends the open span and starts the new one at the same instant.
    public mutating func pause(at t: Double, reason: PauseReason) -> [PauseChange] {
        guard !stopped, open?.reason != reason else { return [] }
        let ended = end(at: t, resumed: false)
        open = (t, reason)
        return ended + [.paused(at: t, reason: reason)]
    }

    public mutating func resume(at t: Double) -> [PauseChange] {
        guard !stopped else { return [] }
        let ended = end(at: t, resumed: true)
        return ended.isEmpty ? [] : ended + [.resumed(at: t)]
    }

    /// The open span gets its end for the gap events, but stays open: audio that a device delivers after the
    /// stop is silent too. After the stop, every command does nothing.
    public mutating func stop(at t: Double) -> [PauseChange] {
        guard !stopped else { return [] }
        stopped = true
        guard let open else { return [] }
        return [.ended(EndedSpan(start: open.start, end: max(t, open.start), reason: open.reason, resumed: false))]
    }

    private mutating func end(at t: Double, resumed: Bool) -> [PauseChange] {
        guard let open else { return [] }
        let span = EndedSpan(start: open.start, end: t, reason: open.reason, resumed: resumed)
        ended.append(span)
        self.open = nil
        return [.ended(span)]
    }

    /// The seconds from the session start to `t` that lie outside every span.
    public func unpausedSeconds(upTo t: Double) -> Double {
        let spans = ended.map { ($0.start, $0.end) } + (open.map { [($0.start, Double.infinity)] } ?? [])
        return spans.reduce(t) { unpaused, span in unpaused - max(0, min(span.1, t) - span.0) }
    }

    /// The frames of a chunk outside every span and resume guard of its track, as index ranges in order. Frame
    /// `i` of a chunk that starts at `startSeconds` is session frame `round(startSeconds * sampleRate) + i`, as
    /// on the track timeline.
    public func keptFrames(startSeconds: Double, frames: Int, resumeGuard: Double = 0) -> [Range<Int>] {
        let first = frame(startSeconds)
        let gaps = ended.map { $0.gap(resumeGuard: resumeGuard) }
        let spans = gaps.map { frame($0.start)..<frame($0.end) } + (open.map { [frame($0.start)..<Int.max] } ?? [])
        var kept: [Range<Int>] = []
        var cursor = 0
        for span in spans {
            let lower = min(max(span.lowerBound, first), first + frames) - first
            let upper = min(max(span.upperBound, first), first + frames) - first
            if lower > cursor { kept.append(cursor..<lower) }
            cursor = max(cursor, upper)
        }
        if cursor < frames { kept.append(cursor..<frames) }
        return kept
    }

    /// The chunk with every frame inside a span or a resume guard set to 0, so the track keeps its length and
    /// its timeline.
    public func silenced(_ samples: [Float], startSeconds: Double, resumeGuard: Double = 0) -> [Float] {
        let kept = keptFrames(startSeconds: startSeconds, frames: samples.count, resumeGuard: resumeGuard)
        guard kept != [0..<samples.count] else { return samples }
        var out = [Float](repeating: 0, count: samples.count)
        for range in kept { out[range] = samples[range] }
        return out
    }

    private func frame(_ seconds: Double) -> Int { Int((seconds * sampleRate).rounded()) }
}
