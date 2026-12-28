import XCTest
@testable import BircherCaptureCore

final class ReferenceAlignerTests: XCTestCase {
    func testPairsMicWithTheReferenceAtTheSamePosition() {
        var aligner = ReferenceAligner(maxLagFrames: 16_000, leadFrames: 0)
        XCTAssertNil(aligner.addReference([1, 2, 3]))
        XCTAssertEqual(aligner.addMic([10, 20]), AlignedAudio(mic: [10, 20], reference: [1, 2]))
        XCTAssertEqual(aligner.addMic([30, 40]), AlignedAudio(mic: [30], reference: [3]))
    }

    func testMicWaitsAtMostMaxLagThenLateReferenceIsDropped() {
        var aligner = ReferenceAligner(maxLagFrames: 2, leadFrames: 0)
        XCTAssertEqual(aligner.addMic([1, 2, 3, 4, 5]), AlignedAudio(mic: [1, 2, 3], reference: [0, 0, 0]))
        XCTAssertEqual(aligner.addReference([7, 7, 7, 8]), AlignedAudio(mic: [4], reference: [8]))
        XCTAssertEqual(aligner.addReference([9]), AlignedAudio(mic: [5], reference: [9]))
    }

    func testMicKeepsFlowingWhileTheReferenceStalls() {
        var aligner = ReferenceAligner(maxLagFrames: 2, leadFrames: 0)
        XCTAssertEqual(aligner.addMic([1, 2, 3]), AlignedAudio(mic: [1], reference: [0]))
        XCTAssertEqual(aligner.addMic([4]), AlignedAudio(mic: [2], reference: [0]))
    }

    func testReferenceKeepsAtMostMaxLagAheadOfAStalledMic() {
        var aligner = ReferenceAligner(maxLagFrames: 2, leadFrames: 0)
        XCTAssertNil(aligner.addReference([1, 2, 3, 4, 5]))
        XCTAssertEqual(aligner.addMic([10, 20, 30, 40]), AlignedAudio(mic: [10, 20, 30, 40], reference: [0, 0, 0, 4]))
        XCTAssertEqual(aligner.addMic([50, 60]), AlignedAudio(mic: [50], reference: [5]))
    }

    func testLeadPairsTheMicWithLaterReference() {
        var aligner = ReferenceAligner(maxLagFrames: 16_000, leadFrames: 2)
        XCTAssertNil(aligner.addReference([1, 2, 3, 4]))
        XCTAssertEqual(aligner.addMic([10, 20, 30]), AlignedAudio(mic: [10, 20], reference: [3, 4]))
        XCTAssertEqual(aligner.endReference(), AlignedAudio(mic: [30], reference: [0]))
    }

    func testEndingTheReferenceReleasesTheMicWithSilence() {
        var aligner = ReferenceAligner(maxLagFrames: 16_000, leadFrames: 0)
        XCTAssertNil(aligner.addReference([9]))
        XCTAssertEqual(aligner.addMic([1, 2]), AlignedAudio(mic: [1], reference: [9]))
        XCTAssertEqual(aligner.endReference(), AlignedAudio(mic: [2], reference: [0]))
        XCTAssertNil(aligner.endReference())
        XCTAssertEqual(aligner.addMic([3]), AlignedAudio(mic: [3], reference: [0]))
    }
}
