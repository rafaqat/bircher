import Foundation

/// Exact word timing from Kokoro's predicted durations, known before playback starts.
public enum KokoroAneWordTiming {
    /// One predicted-duration frame is 600 samples at 24 kHz (25 ms).
    public static let samplesPerFrame = 600

    /// Seconds at the start of `frame`, with one rounding (exact for whole milliseconds).
    static func seconds(atFrame frame: Int) -> TimeInterval {
        Double(frame * samplesPerFrame) / Double(KokoroAneConstants.sampleRate)
    }

    /// Silence before the first spoken sound: the BOS token's predicted duration.
    public static func leadingSilence(of result: KokoroAneSynthesisResult) -> TimeInterval {
        seconds(atFrame: Int(result.predictedDurations.first ?? 0))
    }

    /// Start time (seconds) of each spoken group: a run of tokens between the space token
    /// and BOS/EOS. Leading silence (BOS) and the gaps between chunks are skipped.
    static func groupStartTimes(inputIds: [Int32], predictedDurations: [Int32], spaceId: Int32) -> [TimeInterval] {
        var starts: [TimeInterval] = []
        var frame = 0
        var inGroup = false
        for (id, duration) in zip(inputIds, predictedDurations) {
            let isSeparator = id == spaceId || id == KokoroAneConstants.bosTokenId
            if !isSeparator && !inGroup {
                starts.append(seconds(atFrame: frame))
            }
            inGroup = !isSeparator
            frame += Int(duration)
        }
        return starts
    }
}
