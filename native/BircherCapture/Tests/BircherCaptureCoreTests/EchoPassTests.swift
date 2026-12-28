import XCTest
@testable import BircherCaptureCore

/// Cancels the reference exactly and returns each sample `delay` samples late, like LocalVQE's hop delay.
actor DelayingEnhancer: EchoEnhancer {
    private let delay: Int
    private let failOnCall: Int?
    private var calls = 0
    private var pending: [Float] = []

    init(delay: Int, failOnCall: Int? = nil) {
        self.delay = delay
        self.failOnCall = failOnCall
    }

    func enhance(mic: [Float], reference: [Float]) async throws -> [Float] {
        calls += 1
        if calls == failOnCall {
            pending = []
            throw CancellationError()
        }
        pending += zip(mic, reference).map { $0 - $1 }
        let ready = max(0, pending.count - delay)
        defer { pending.removeFirst(ready) }
        return Array(pending.prefix(ready))
    }

    func flush() async throws -> [Float] {
        defer { pending = [] }
        return pending
    }
}

final class EchoPassTests: XCTestCase {
    func testOutputKeepsEveryMicSampleAtItsPosition() async {
        var pass = EchoPass(warn: { _ in })
        pass.use(DelayingEnhancer(delay: 3))
        var out = await pass.process(AlignedAudio(mic: [5, 5, 5, 5], reference: [1, 2, 3, 4]))
        out += await pass.process(AlignedAudio(mic: [9, 9], reference: [0, 1]))
        out += await pass.finish()
        XCTAssertEqual(out, [4, 3, 2, 1, 9, 8])
    }

    func testAFailedModelHandsOverTheRawSamplesItHeld() async {
        var warnings: [String] = []
        var pass = EchoPass(warn: { warnings.append($0) })
        pass.use(DelayingEnhancer(delay: 3, failOnCall: 2))
        var out = await pass.process(AlignedAudio(mic: [5, 6, 7, 8], reference: [1, 2, 3, 4]))
        out += await pass.process(AlignedAudio(mic: [9, 9], reference: [0, 1]))
        out += await pass.process(AlignedAudio(mic: [3], reference: [1]))
        out += await pass.finish()
        XCTAssertEqual(out, [4, 6, 7, 8, 9, 9, 3])
        XCTAssertEqual(warnings.count, 1)
    }
}
