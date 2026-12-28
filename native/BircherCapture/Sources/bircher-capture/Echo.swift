import FluidAudio
import Foundation
import BircherCaptureCore

extension LocalVqeStream: EchoEnhancer {}

/// LocalVQE removes the meeting audio that the microphone picks up from the speakers. The system track is
/// the reference. The model is causal and gives the same samples for any chunk size, so the 256 ms model
/// serves live capture (ASR already waits seconds per chunk) and the batch rebuild.
enum EchoModel {
    static let config = LocalVqeConfig(variant: .v13, chunk: .batch256ms)

    static func load() async throws -> LocalVqeStream {
        try await LocalVqeManager(config: config).makeStream()
    }

    static func warning(_ message: String) -> Events.Warning {
        Events.Warning(
            code: "echo_cancellation_unavailable",
            message: "\(message). The mic track is transcribed without echo cancellation.")
    }

    /// Cleans a whole mic recording with the same lead and model steps as live capture. Both files are whole,
    /// so the live aligner's waiting rules do not apply. It goes through in 10 s slices, so a long meeting
    /// does not hold extra copies of both files.
    static func clean(_ mic: [Float], reference: [Float], emitter: Emitter) async -> [Float] {
        let warn = { emitter.emit(warning($0)) }
        var echoPass = EchoPass(warn: warn)
        do {
            echoPass.use(try await load())
        } catch {
            warn("cannot load the echo cancellation model: \(error)")
            return mic
        }
        let lead = ReferenceAligner.defaultLeadFrames
        var out: [Float] = []
        out.reserveCapacity(mic.count)
        for start in stride(from: 0, to: mic.count, by: 160_000) {
            let positions = start..<min(start + 160_000, mic.count)
            let ahead = positions.map { $0 + lead < reference.count ? reference[$0 + lead] : 0 }
            out += await echoPass.process(AlignedAudio(mic: Array(mic[positions]), reference: ahead))
        }
        out += await echoPass.finish()
        return out
    }
}
