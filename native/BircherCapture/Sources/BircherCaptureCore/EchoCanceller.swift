import Foundation

/// Cleans the live mic track before ASR. Both track queues add their placed samples. The mic file keeps the
/// raw audio, so a rebuild can clean it again from the two files.
public final class EchoCanceller: @unchecked Sendable {
    private let lock = NSLock()
    private var aligner: ReferenceAligner
    private var ready: EchoEnhancer?
    private let input: AsyncStream<AlignedAudio>
    private let continuation: AsyncStream<AlignedAudio>.Continuation
    private let warn: (String) -> Void

    public init(aligner: ReferenceAligner = ReferenceAligner(), warn: @escaping (String) -> Void) {
        self.aligner = aligner
        self.warn = warn
        (input, continuation) = AsyncStream<AlignedAudio>.makeStream()
    }

    public func addMic(_ samples: [Float]) { pass { $0.addMic(samples) } }

    public func addReference(_ samples: [Float]) { pass { $0.addReference(samples) } }

    /// The system track stopped or never started.
    public func endReference() { pass { $0.endReference() } }

    /// Call after both tracks have handed over their last samples.
    public func endInput() {
        endReference()
        continuation.finish()
    }

    /// The model loads while the capture runs. Until it is ready the mic passes raw, so a slow download never
    /// delays the transcript or the stop.
    public func use(_ enhancer: EchoEnhancer) {
        lock.withLock { ready = enhancer }
    }

    /// The lock keeps the stream in position order when both track queues add at once.
    private func pass(_ step: (inout ReferenceAligner) -> AlignedAudio?) {
        lock.withLock {
            if let audio = step(&aligner) { continuation.yield(audio) }
        }
    }

    /// Hands every mic sample to `output`, in order, cleaned when the model is ready. Returns after `endInput`.
    public func run(output: ([Float]) -> Void) async {
        var echoPass = EchoPass(warn: warn)
        var started = false
        for await audio in input {
            if !started, let enhancer = lock.withLock({ ready }) {
                echoPass.use(enhancer)
                started = true
            }
            output(await echoPass.process(audio))
        }
        output(await echoPass.finish())
    }
}
