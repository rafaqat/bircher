import Foundation

/// One stretch of speech of one speaker on the session timeline. `speaker` is the model's output slot. It
/// names the same voice for the whole recording, and nothing outside the recording.
public struct SpeakerSpan: Encodable, Equatable, Sendable {
    public let speaker: Int
    public let start: Double
    public let end: Double
    public init(speaker: Int, start: Double, end: Double) {
        self.speaker = speaker
        self.start = start
        self.end = end
    }
}

/// Who spoke in one window of a track. The windows of a track follow each other with no space between them,
/// so a speaker who talks through the end of one window has a span that ends there and a span that starts
/// the next window.
public struct SpeakerWindow: Equatable, Sendable {
    public let start: Double
    public let end: Double
    public let spans: [SpeakerSpan]

    public init(start: Double, end: Double, spans: [SpeakerSpan]) {
        self.start = start
        self.end = end
        self.spans = spans
    }

    /// `probabilities` holds one row of `speakers` values for each frame, the rows one after the other. The
    /// first row is frame `startFrame` of the track. A speaker is active in a frame at `threshold` or above.
    public init(probabilities: [Float], speakers: Int, startFrame: Int, frameSeconds: Double, threshold: Float = 0.5) {
        precondition(speakers > 0 && probabilities.count % speakers == 0)
        let frames = probabilities.count / speakers
        let time = { (frame: Int) in Double(startFrame + frame) * frameSeconds }
        var spans: [SpeakerSpan] = []
        for speaker in 0..<speakers {
            var open: Int?
            for frame in 0...frames {
                let active = frame < frames && probabilities[frame * speakers + speaker] >= threshold
                if active, open == nil { open = frame }
                if !active, let first = open {
                    spans.append(SpeakerSpan(speaker: speaker, start: time(first), end: time(frame)))
                    open = nil
                }
            }
        }
        self.start = time(0)
        self.end = time(frames)
        self.spans = spans.sorted { ($0.start, $0.speaker) < ($1.start, $1.speaker) }
    }
}
