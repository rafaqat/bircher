import XCTest
@testable import BircherCaptureCore

final class LinearEchoCancellerTests: XCTestCase {
    private var small: LinearEchoCanceller.Config {
        var config = LinearEchoCanceller.Config()
        config.taps = 32
        config.maxLagFrames = 256
        config.preEchoFrames = 8
        config.windowFrames = 4_000
        config.refitFrames = 480
        config.minFitFrames = 800
        config.maxHoldFrames = 1_600
        return config
    }

    private func noise(_ count: Int, seed: UInt64) -> [Float] {
        var state = seed
        return (0..<count).map { _ in
            state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return Float(Int64(bitPattern: state) >> 40) / Float(1 << 23)
        }
    }

    /// The speaker path: two taps, 37 and 40 samples after the reference.
    private func echo(of reference: [Float]) -> [Float] {
        reference.indices.map { n in
            (n >= 37 ? 0.5 * reference[n - 37] : 0) + (n >= 40 ? 0.25 * reference[n - 40] : 0)
        }
    }

    private func run(_ canceller: inout LinearEchoCanceller, mic: [Float], reference: [Float]) -> [Float] {
        var out: [Float] = []
        for start in stride(from: 0, to: mic.count, by: 400) {
            let chunk = start..<min(start + 400, mic.count)
            out += canceller.process(AlignedAudio(mic: Array(mic[chunk]), reference: Array(reference[chunk]))).mic
        }
        return out + canceller.finish().mic
    }

    private func energy(_ samples: [Float]) -> Float {
        samples.reduce(0) { $0 + $1 * $1 }
    }

    func testSolvesAToeplitzSystem() {
        let x = solveToeplitz([4, 2, 1], [4, 2, 7])
        XCTAssertEqual(x[0], 1, accuracy: 1e-12)
        XCTAssertEqual(x[1], -1, accuracy: 1e-12)
        XCTAssertEqual(x[2], 2, accuracy: 1e-12)
    }

    func testRemovesTheEchoFromTheFirstSampleAndKeepsTheUsersSignal() {
        let reference = noise(8_000, seed: 1)
        let user = noise(8_000, seed: 2).map { 0.1 * $0 }
        let speaker = echo(of: reference)
        var canceller = LinearEchoCanceller(config: small)
        let out = run(&canceller, mic: zip(speaker, user).map(+), reference: reference)
        XCTAssertEqual(out.count, 8_000)
        let left = zip(out, user).map(-)
        XCTAssertLessThan(energy(left), 0.01 * energy(speaker))
        XCTAssertLessThan(energy(Array(left[..<800])), 0.01 * energy(Array(speaker[..<800])))
    }

    func testAMicWithNoSystemAudioPassesUnchangedAndAtOnce() {
        let mic = noise(1_200, seed: 3)
        var canceller = LinearEchoCanceller(config: small)
        let first = canceller.process(AlignedAudio(mic: mic, reference: [Float](repeating: 0, count: 1_200)))
        XCTAssertEqual(first.mic, mic)
        XCTAssertEqual(canceller.finish().mic, [])
    }

    func testTheStartWaitsOneTimeAndThenPassesRawUntilTheFirstFilter() {
        var config = small
        config.minFitFrames = 3_200
        config.maxHoldFrames = 800
        let reference = noise(1_600, seed: 4)
        let mic = echo(of: reference)
        var canceller = LinearEchoCanceller(config: config)
        var outputs: [[Float]] = []
        for start in stride(from: 0, to: 1_600, by: 400) {
            let chunk = start..<start + 400
            outputs.append(canceller.process(AlignedAudio(mic: Array(mic[chunk]), reference: Array(reference[chunk]))).mic)
        }
        XCTAssertEqual(outputs.map(\.count), [0, 800, 400, 400])
        XCTAssertEqual(outputs.flatMap { $0 }, mic)
    }

    func testTheReferenceStaysInStepWithTheMic() {
        let reference = noise(2_400, seed: 5)
        var canceller = LinearEchoCanceller(config: small)
        var out: [Float] = []
        var counts: [Int] = []
        for start in stride(from: 0, to: 2_400, by: 400) {
            let chunk = start..<start + 400
            let audio = canceller.process(AlignedAudio(mic: echo(of: reference).dropFirst(start).prefix(400).map { $0 }, reference: Array(reference[chunk])))
            XCTAssertEqual(audio.mic.count, audio.reference.count)
            counts.append(audio.mic.count)
            out += audio.reference
        }
        XCTAssertEqual(counts, [0, 800, 400, 400, 400, 400])
        XCTAssertEqual(out, reference)
    }
}
