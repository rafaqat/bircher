import XCTest
@testable import BircherCaptureCore

final class EchoCancellerTests: XCTestCase {
    func testCleansTheMicWithTheReferenceOneLeadLater() async {
        let canceller = EchoCanceller(aligner: ReferenceAligner(maxLagFrames: 16_000, leadFrames: 1), warn: { _ in })
        canceller.use(DelayingEnhancer(delay: 2))
        canceller.addReference([1, 2, 3])
        canceller.addMic([5, 5, 5])
        canceller.endInput()
        var out: [Float] = []
        await canceller.run { out += $0 }
        XCTAssertEqual(out, [3, 2, 5])
    }

    func testPassesTheRawMicAndStopsWhileTheModelIsNotReady() async {
        let canceller = EchoCanceller(aligner: ReferenceAligner(maxLagFrames: 16_000, leadFrames: 1), warn: { _ in })
        canceller.addReference([1, 2, 3])
        canceller.addMic([5, 6, 7])
        canceller.endInput()
        var out: [Float] = []
        await canceller.run { out += $0 }
        XCTAssertEqual(out, [5, 6, 7])
    }
}
