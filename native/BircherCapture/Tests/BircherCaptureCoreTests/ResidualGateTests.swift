import XCTest
@testable import BircherCaptureCore

final class ResidualGateTests: XCTestCase {
    private var small: ResidualGate.Config {
        var config = ResidualGate.Config()
        config.frame = 2
        config.smoothFrames = 0
        config.hangFrames = 1
        return config
    }

    private func run(_ gate: inout ResidualGate, clean: [Float], raw: [Float], chunk: Int) -> [Float] {
        var out: [Float] = []
        for start in stride(from: 0, to: clean.count, by: chunk) {
            let positions = start..<min(start + chunk, clean.count)
            out += gate.process(clean: Array(clean[positions]), raw: Array(raw[positions]))
        }
        return out + gate.finish()
    }

    func testSilencesFramesFarBelowTheRawMicAndKeepsTheFramesNextToSpeech() {
        // Frame 3 passes: the cleaned level is within 20 dB of the raw level. Frames 2 and 4 are next to it.
        let raw = [Float](repeating: 1, count: 13)
        let clean: [Float] = [0.05, 0.05, 0.05, 0.05, 0.02, 0.02, 0.5, 0.5, 0.03, 0.03, 0.05, 0.05, 0.05]
        for chunk in [1, 3, 13] {
            var gate = ResidualGate(config: small)
            XCTAssertEqual(
                run(&gate, clean: clean, raw: raw, chunk: chunk),
                [0, 0, 0, 0, 0.02, 0.02, 0.5, 0.5, 0.03, 0.03, 0, 0, 0], "chunk \(chunk)")
        }
    }

    func testKeepsAudioTheStagesDidNotChange() {
        let mic: [Float] = [0.3, -0.2, 0.1, 0, 0, 0, 0.4]
        var gate = ResidualGate(config: small)
        XCTAssertEqual(run(&gate, clean: mic, raw: mic, chunk: 2), mic)
    }

    func testSmoothsTheLevelsOverNearFrames() {
        var config = small
        config.smoothFrames = 1
        config.hangFrames = 0
        // Frame 1 alone is 26 dB down. With its neighbours the level is 7.8 dB down, so it stays.
        let clean: [Float] = [0.5, 0.5, 0.05, 0.05, 0.5, 0.5]
        var gate = ResidualGate(config: config)
        XCTAssertEqual(run(&gate, clean: clean, raw: [Float](repeating: 1, count: 6), chunk: 6), clean)
    }
}
