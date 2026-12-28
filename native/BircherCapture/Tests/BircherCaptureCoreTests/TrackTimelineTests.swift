import XCTest
@testable import BircherCaptureCore

final class TrackTimelineTests: XCTestCase {
    func testContiguousChunksNeedNoPadding() {
        var timeline = TrackTimeline()
        XCTAssertEqual(timeline.place(startSeconds: 0, frames: 1600), Placement(padFrames: 0, dropFrames: 0, gap: nil))
        XCTAssertEqual(timeline.place(startSeconds: 0.1, frames: 1600), Placement(padFrames: 0, dropFrames: 0, gap: nil))
        XCTAssertEqual(timeline.writtenFrames, 3200)
    }

    func testJitterBelowToleranceIsIgnored() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 1600)
        XCTAssertEqual(timeline.place(startSeconds: 0.2, frames: 1600), Placement(padFrames: 0, dropFrames: 0, gap: nil))
    }

    func testHoleIsPaddedAndReported() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        let placement = timeline.place(startSeconds: 3.0, frames: 1600, afterRestart: true)
        XCTAssertEqual(placement, Placement(padFrames: 32_000, dropFrames: 0, gap: Gap(start: 1.0, end: 3.0, reason: .deviceChange)))
        XCTAssertEqual(timeline.writtenFrames, 49_600)
    }

    func testShortLeadingOffsetIsPaddedSilently() {
        var timeline = TrackTimeline()
        XCTAssertEqual(timeline.place(startSeconds: 0.4, frames: 1600), Placement(padFrames: 6400, dropFrames: 0, gap: nil))
    }

    func testLongLeadingOffsetIsReportedAsUnavailable() {
        var timeline = TrackTimeline()
        let placement = timeline.place(startSeconds: 2.5, frames: 1600)
        XCTAssertEqual(placement.gap, Gap(start: 0, end: 2.5, reason: .unavailable))
    }

    func testOverlapTrimsTheChunkHead() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(timeline.place(startSeconds: 0.5, frames: 16_000), Placement(padFrames: 0, dropFrames: 8000, gap: nil))
        XCTAssertEqual(timeline.writtenFrames, 24_000)
    }

    func testAfterARestartAHoleOfTenMillisecondsIsADeviceChangeGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        let placement = timeline.place(startSeconds: 1.01, frames: 1600, afterRestart: true)
        XCTAssertEqual(placement, Placement(padFrames: 160, dropFrames: 0, gap: Gap(start: 1.0, end: 1.01, reason: .deviceChange)))
        XCTAssertEqual(timeline.writtenFrames, 17_760)
    }

    func testAfterARestartAHoleBelowTenMillisecondsIsNoGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(
            timeline.place(startSeconds: 1.009, frames: 1600, afterRestart: true),
            Placement(padFrames: 0, dropFrames: 0, gap: nil))
        XCTAssertEqual(timeline.writtenFrames, 17_600)
    }

    func testAfterARestartAnOverlapIsTrimmedWithoutAGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(
            timeline.place(startSeconds: 0.5, frames: 16_000, afterRestart: true),
            Placement(padFrames: 0, dropFrames: 8000, gap: nil))
    }

    func testAfterARestartTheFirstAudioOfTheTrackIsPlacedByItsTime() {
        var timeline = TrackTimeline()
        XCTAssertEqual(
            timeline.place(startSeconds: 0.05, frames: 1600, afterRestart: true),
            Placement(padFrames: 800, dropFrames: 0, gap: nil))
    }

    func testWithoutARestartAHoleOfOneHundredMillisecondsIsNoGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(timeline.place(startSeconds: 1.1, frames: 1600), Placement(padFrames: 0, dropFrames: 0, gap: nil))
    }

    func testAtTheStopATrackThatEndedEarlyGetsADropoutGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(
            timeline.trailingGap(stopSeconds: 4.2, awaitingRestart: false),
            Gap(start: 1.0, end: 4.2, reason: .dropout))
    }

    func testAtTheStopATrackThatWaitedForARestartGetsADeviceChangeGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertEqual(
            timeline.trailingGap(stopSeconds: 4.2, awaitingRestart: true),
            Gap(start: 1.0, end: 4.2, reason: .deviceChange))
    }

    func testAtTheStopATrackWithoutAudioGetsAnUnavailableGap() {
        let timeline = TrackTimeline()
        XCTAssertEqual(
            timeline.trailingGap(stopSeconds: 4.2, awaitingRestart: true),
            Gap(start: 0, end: 4.2, reason: .unavailable))
    }

    func testAtTheStopATrackThatEndsWithinTheToleranceGetsNoGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 16_000)
        XCTAssertNil(timeline.trailingGap(stopSeconds: 1.15, awaitingRestart: true))
        XCTAssertEqual(
            timeline.trailingGap(stopSeconds: 1.151, awaitingRestart: false),
            Gap(start: 1.0, end: 1.151, reason: .dropout))
    }

    func testAtTheStopATrackThatRanAheadOfTheClockGetsNoGap() {
        var timeline = TrackTimeline()
        _ = timeline.place(startSeconds: 0, frames: 32_000)
        XCTAssertNil(timeline.trailingGap(stopSeconds: 1.0, awaitingRestart: false))
    }
}
