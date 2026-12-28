import XCTest
@testable import BircherCaptureCore

final class PauseSpansTests: XCTestCase {
    func testChunksBeforeInsideAndAfterASpan() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .paused)
        _ = spans.resume(at: 10)
        XCTAssertEqual(spans.keptFrames(startSeconds: 4.9, frames: 1600), [0..<1600])
        XCTAssertEqual(spans.keptFrames(startSeconds: 7.0, frames: 1600), [])
        XCTAssertEqual(spans.keptFrames(startSeconds: 10.0, frames: 1600), [0..<1600])
    }

    /// The span [5, 10) s holds session frames 80 000 to 159 999.
    func testChunksThatStraddleASpanBorderKeepTheFramesOutsideIt() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .paused)
        _ = spans.resume(at: 10)
        XCTAssertEqual(spans.keptFrames(startSeconds: 4.95, frames: 1600), [0..<800])
        XCTAssertEqual(spans.keptFrames(startSeconds: 9.95, frames: 1600), [800..<1600])
    }

    /// The span [5.02, 5.05) s holds session frames 80 320 to 80 799.
    func testAChunkThatCoversAShortSpanKeepsBothSides() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5.02, reason: .private)
        _ = spans.resume(at: 5.05)
        XCTAssertEqual(spans.keptFrames(startSeconds: 5.0, frames: 1600), [0..<320, 800..<1600])
    }

    func testAChunkDeliveredAfterResumeWithTimesInsideTheSpanIsDropped() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .private)
        _ = spans.resume(at: 10)
        XCTAssertEqual(spans.keptFrames(startSeconds: 9.9, frames: 1600), [])
        XCTAssertEqual(spans.keptFrames(startSeconds: 4.99, frames: 1600), [0..<160])
    }

    /// The spans [5, 7) and [7, 9) s hold session frames 80 000 to 143 999.
    func testASecondPauseChangesTheSpanOnlyForTheOtherReason() {
        var spans = PauseSpans()
        XCTAssertEqual(spans.resume(at: 1), [])
        XCTAssertEqual(spans.pause(at: 5, reason: .paused), [.paused(at: 5, reason: .paused)])
        XCTAssertEqual(spans.pause(at: 6, reason: .paused), [])
        XCTAssertEqual(
            spans.pause(at: 7, reason: .private),
            [.ended(EndedSpan(start: 5, end: 7, reason: .paused, resumed: false)), .paused(at: 7, reason: .private)])
        XCTAssertEqual(spans.resume(at: 9), [.ended(EndedSpan(start: 7, end: 9, reason: .private, resumed: true)), .resumed(at: 9)])
        XCTAssertEqual(spans.resume(at: 10), [])
        XCTAssertEqual(spans.keptFrames(startSeconds: 4.9, frames: 80_000), [0..<1600, 65_600..<80_000])
    }

    func testTheTimeInsideASpanIsNotUnpausedTime() {
        var spans = PauseSpans()
        _ = spans.pause(at: 3, reason: .paused)
        XCTAssertEqual(spans.unpausedSeconds(upTo: 20), 3, "the span is open")
        _ = spans.resume(at: 23)
        XCTAssertEqual(spans.unpausedSeconds(upTo: 30), 10)
        XCTAssertEqual(spans.unpausedSeconds(upTo: 10), 3, "a time inside the closed span")
    }

    func testStopEndsTheOpenSpanWithoutAResume() {
        var idle = PauseSpans()
        XCTAssertEqual(idle.stop(at: 2), [])
        var spans = PauseSpans()
        _ = spans.pause(at: 5.5, reason: .private)
        XCTAssertTrue(spans.isPaused)
        XCTAssertEqual(spans.stop(at: 8), [.ended(EndedSpan(start: 5.5, end: 8, reason: .private, resumed: false))])
    }

    /// A long sleep stops the recording at the time of the sleep notice. A pause can come just after it.
    func testAStopBeforeTheStartOfTheOpenSpanEndsItWithNoLength() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5.5, reason: .paused)
        XCTAssertEqual(spans.stop(at: 5.2), [.ended(EndedSpan(start: 5.5, end: 5.5, reason: .paused, resumed: false))])
    }

    /// The span [5, 10) s ends at session frame 160 000. With the guard, the track is silent to frame 168 000.
    func testATrackWithAResumeGuardStaysSilentThatLongAfterTheResume() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .paused)
        let changes = spans.resume(at: 10)
        XCTAssertEqual(changes, [.ended(EndedSpan(start: 5, end: 10, reason: .paused, resumed: true)), .resumed(at: 10)])
        guard case let .ended(span) = changes[0] else { return XCTFail("no ended span") }
        XCTAssertEqual(span.gap(resumeGuard: 0.5), Gap(start: 5, end: 10.5, reason: .paused))
        XCTAssertEqual(span.gap(resumeGuard: 0), Gap(start: 5, end: 10, reason: .paused))
        XCTAssertEqual(spans.keptFrames(startSeconds: 9.9, frames: 16_000, resumeGuard: 0.5), [9_600..<16_000])
        XCTAssertEqual(spans.keptFrames(startSeconds: 9.9, frames: 16_000, resumeGuard: 0), [1_600..<16_000])
        let chunk = [Float](repeating: 0.5, count: 1600)
        XCTAssertEqual(
            spans.silenced(chunk, startSeconds: 10.45, resumeGuard: 0.5),
            [Float](repeating: 0, count: 800) + [Float](repeating: 0.5, count: 800))
    }

    /// The spans [5, 7) and [7, 9) s. Only the second one ends with a resume.
    func testASpanThatAPauseWithTheOtherReasonEndsHasNoResumeGuard() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .paused)
        guard case let .ended(first) = spans.pause(at: 7, reason: .private)[0] else { return XCTFail("no ended span") }
        XCTAssertEqual(first.gap(resumeGuard: 0.5), Gap(start: 5, end: 7, reason: .paused))
        guard case let .ended(second) = spans.resume(at: 9)[0] else { return XCTFail("no ended span") }
        XCTAssertEqual(second.gap(resumeGuard: 0.5), Gap(start: 7, end: 9.5, reason: .private))
    }

    func testASpanThatStopEndsHasNoResumeGuard() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5.5, reason: .private)
        guard case let .ended(span) = spans.stop(at: 8)[0] else { return XCTFail("no ended span") }
        XCTAssertEqual(span.gap(resumeGuard: 0.5), Gap(start: 5.5, end: 8, reason: .private))
    }

    /// The span starts at session frame 88 000. A device can deliver a chunk after the stop.
    func testASpanThatStopEndsStaysInForce() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5.5, reason: .private)
        _ = spans.stop(at: 8)
        XCTAssertEqual(spans.keptFrames(startSeconds: 5.45, frames: 1600), [0..<800])
        XCTAssertEqual(spans.keptFrames(startSeconds: 7.95, frames: 1600), [])
        XCTAssertEqual(spans.keptFrames(startSeconds: 9, frames: 1600, resumeGuard: 0.5), [])
        XCTAssertTrue(spans.isPaused)
    }

    func testAPauseAfterTheStopDoesNothing() {
        var spans = PauseSpans()
        XCTAssertEqual(spans.stop(at: 10.2), [])
        XCTAssertEqual(spans.pause(at: 10.3, reason: .private), [])
        XCTAssertFalse(spans.isPaused)
        XCTAssertEqual(spans.keptFrames(startSeconds: 10.3, frames: 1600), [0..<1600])
    }

    func testACommandAfterTheStopOfASpanDoesNothing() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5, reason: .paused)
        _ = spans.stop(at: 8)
        XCTAssertEqual(spans.resume(at: 8.1), [])
        XCTAssertEqual(spans.pause(at: 8.2, reason: .private), [])
        XCTAssertEqual(spans.stop(at: 8.3), [])
        XCTAssertEqual(spans.keptFrames(startSeconds: 9, frames: 1600), [])
    }

    func testOnlyTheMicTrackHasAResumeGuard() {
        XCTAssertEqual(PauseSpans.resumeGuard(track: "mic"), 0.5)
        XCTAssertEqual(PauseSpans.resumeGuard(track: "system"), 0)
    }

    func testSilencedSetsTheFramesInsideASpanToZero() {
        var spans = PauseSpans()
        _ = spans.pause(at: 5.02, reason: .paused)
        _ = spans.resume(at: 5.05)
        let chunk = [Float](repeating: 0.5, count: 1600)
        XCTAssertEqual(
            spans.silenced(chunk, startSeconds: 5.0),
            [Float](repeating: 0.5, count: 320) + [Float](repeating: 0, count: 480) + [Float](repeating: 0.5, count: 800))
        XCTAssertEqual(spans.silenced(chunk, startSeconds: 6.0), chunk)
    }
}
