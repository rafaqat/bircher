/// A streaming echo canceller, such as a LocalVQE stream. It may return samples later than it gets them, and
/// `flush` returns the rest.
public protocol EchoEnhancer: Sendable {
    func enhance(mic: [Float], reference: [Float]) async throws -> [Float]
    func flush() async throws -> [Float]
}

/// Runs aligned audio through the echo stages: the linear stage, the echo model, and the residual gate. ASR
/// word times come from sample counts, so the output has exactly one sample per mic sample, in order.
/// Without a model the output is the raw mic audio. After a model failure, the samples the model held come
/// out as the linear stage left them, and later samples come out raw.
public struct EchoPass {
    private var enhancer: EchoEnhancer?
    private var linear: LinearEchoCanceller
    private var gate: ResidualGate
    private let warn: (String) -> Void
    /// Copies of the samples the model has taken and not returned yet.
    private var held: [Float] = []
    /// The raw mic samples at the positions the model has not returned yet.
    private var raw: [Float] = []

    public init(
        linear: LinearEchoCanceller = LinearEchoCanceller(), gate: ResidualGate = ResidualGate(),
        warn: @escaping (String) -> Void
    ) {
        self.linear = linear
        self.gate = gate
        self.warn = warn
    }

    public mutating func use(_ enhancer: EchoEnhancer) {
        self.enhancer = enhancer
    }

    public mutating func process(_ audio: AlignedAudio) async -> [Float] {
        guard let active = enhancer else { return audio.mic }
        raw.append(contentsOf: audio.mic)
        let step = linear.process(audio)
        held.append(contentsOf: step.mic)
        guard !step.mic.isEmpty else { return [] }
        do {
            return gated(try await active.enhance(mic: step.mic, reference: step.reference))
        } catch {
            return fail(error)
        }
    }

    public mutating func finish() async -> [Float] {
        guard let active = enhancer else { return [] }
        let step = linear.finish()
        held.append(contentsOf: step.mic)
        do {
            var out = step.mic.isEmpty ? [] : gated(try await active.enhance(mic: step.mic, reference: step.reference))
            out += gated(try await active.flush())
            return out + gate.finish()
        } catch {
            return fail(error)
        }
    }

    private mutating func gated(_ clean: [Float]) -> [Float] {
        defer {
            held.removeFirst(min(clean.count, held.count))
            raw.removeFirst(min(clean.count, raw.count))
        }
        // A model that returns more samples than it took gets silence as the raw audio of the excess.
        let excess = max(0, clean.count - raw.count)
        return gate.process(clean: clean, raw: raw.prefix(clean.count) + [Float](repeating: 0, count: excess))
    }

    /// Every sample that is still inside a stage, in order.
    private mutating func fail(_ error: Error) -> [Float] {
        warn("echo cancellation failed: \(error)")
        enhancer = nil
        defer {
            held = []
            raw = []
        }
        return gate.finish() + held + linear.finish().mic
    }
}
