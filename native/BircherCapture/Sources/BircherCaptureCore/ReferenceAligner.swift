/// Mic samples and their reference samples, one for one.
public struct AlignedAudio: Equatable, Sendable {
    public var mic: [Float]
    public var reference: [Float]

    public init(mic: [Float], reference: [Float]) {
        self.mic = mic
        self.reference = reference
    }
}

/// Pairs the mic track with the system track by file position, so echo cancellation sees the meeting audio
/// that played at the same moment. The two tracks arrive on separate queues.
///
/// LocalVQE removes echo that arrives about 30 ms to 1 s after its reference, and none that arrives before
/// it. Each track file can be up to 150 ms off the session clock (`TrackTimeline`), so each mic sample is
/// paired with the reference sample `leadFrames` later in the file. With the default 350 ms, the Kokoro
/// scenario loses its echo from 300 ms before to 600 ms after the system tap.
public struct ReferenceAligner: Sendable {
    public static let defaultLeadFrames = 5_600
    public let maxLagFrames: Int
    /// Mic samples at positions `released ..< released + mic.count`.
    private var mic: [Float] = []
    /// Reference samples at positions `referenceReceived - reference.count ..< referenceReceived`. A reference
    /// sample's position is its file position minus the lead.
    private var reference: [Float] = []
    private var referenceReceived: Int
    private var referenceEnded = false
    private var released = 0

    /// The mic waits at most `maxLagFrames` for the reference.
    public init(maxLagFrames: Int = 16_000, leadFrames: Int = defaultLeadFrames) {
        self.maxLagFrames = maxLagFrames
        referenceReceived = -leadFrames
    }

    public mutating func addMic(_ samples: [Float]) -> AlignedAudio? {
        mic.append(contentsOf: samples)
        return release()
    }

    public mutating func addReference(_ samples: [Float]) -> AlignedAudio? {
        reference.append(contentsOf: samples)
        referenceReceived += samples.count
        return release()
    }

    /// The system track stopped or never started. The mic stops waiting: what it has buffered, and all it
    /// adds later, is released with silence where the reference is missing.
    public mutating func endReference() -> AlignedAudio? {
        referenceEnded = true
        return release()
    }

    private mutating func release() -> AlignedAudio? {
        dropReference(before: released)
        let micEnd = released + mic.count
        let ready = referenceEnded ? micEnd : min(micEnd, max(referenceReceived, micEnd - maxLagFrames))
        let count = ready - released
        var audio: AlignedAudio?
        if count > 0 {
            let silence = min(count, max(0, referenceReceived - reference.count - released))
            let covered = min(count - silence, reference.count)
            var aligned = [Float](repeating: 0, count: silence)
            aligned.append(contentsOf: reference.prefix(covered))
            aligned.append(contentsOf: [Float](repeating: 0, count: count - silence - covered))
            audio = AlignedAudio(mic: Array(mic.prefix(count)), reference: aligned)
            mic.removeFirst(count)
            released = ready
            dropReference(before: released)
        }
        if mic.isEmpty {
            dropReference(before: referenceReceived - maxLagFrames)
        }
        return audio
    }

    private mutating func dropReference(before position: Int) {
        let start = referenceReceived - reference.count
        reference.removeFirst(min(reference.count, max(0, position - start)))
    }
}
