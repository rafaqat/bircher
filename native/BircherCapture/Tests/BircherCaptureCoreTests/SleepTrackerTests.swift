import XCTest
@testable import BircherCaptureCore

final class SleepTrackerTests: XCTestCase {
    func testAShortSleepReportsTheTimeTheSessionClockStood() {
        var tracker = SleepTracker()
        tracker.willSleep(sessionTime: 812.4, continuousTime: 5000)
        // 96 s passed on the clock that runs during sleep, 0.8 s of them with the Mac awake.
        XCTAssertEqual(
            tracker.didWake(sessionTime: 813.2, continuousTime: 5096)?.rounded,
            SystemSleep(t: 812.4, sleptS: 95.2, ended: false))
    }

    func testASleepOfMoreThanThreeHundredSecondsEndsTheRecording() {
        var tracker = SleepTracker()
        tracker.willSleep(sessionTime: 10, continuousTime: 100)
        XCTAssertEqual(
            tracker.didWake(sessionTime: 10, continuousTime: 400), SystemSleep(t: 10, sleptS: 300, ended: false))
        tracker.willSleep(sessionTime: 20, continuousTime: 500)
        XCTAssertEqual(
            tracker.didWake(sessionTime: 20, continuousTime: 800.5), SystemSleep(t: 20, sleptS: 300.5, ended: true))
    }

    func testAWakeWithoutASleepNoticeIsNoSleep() {
        var tracker = SleepTracker()
        XCTAssertNil(tracker.didWake(sessionTime: 5, continuousTime: 50))
        tracker.willSleep(sessionTime: 10, continuousTime: 100)
        XCTAssertEqual(
            tracker.didWake(sessionTime: 10, continuousTime: 130), SystemSleep(t: 10, sleptS: 30, ended: false))
        XCTAssertNil(tracker.didWake(sessionTime: 11, continuousTime: 131), "one wake ends one sleep")
    }

    func testASecondSleepNoticeBeforeTheWakeKeepsTheFirstStart() {
        var tracker = SleepTracker()
        tracker.willSleep(sessionTime: 10, continuousTime: 100)
        tracker.willSleep(sessionTime: 10.5, continuousTime: 160.5)
        XCTAssertEqual(
            tracker.didWake(sessionTime: 11, continuousTime: 201), SystemSleep(t: 10, sleptS: 100, ended: false))
    }

    func testAWakeBeforeTheMacSleptReportsZero() {
        var tracker = SleepTracker()
        tracker.willSleep(sessionTime: 10, continuousTime: 100)
        // The two clocks are read one after the other, so the difference can come out just below zero.
        XCTAssertEqual(
            tracker.didWake(sessionTime: 12.0001, continuousTime: 102), SystemSleep(t: 10, sleptS: 0, ended: false))
    }
}

private extension SystemSleep {
    var rounded: SystemSleep { SystemSleep(t: t, sleptS: (sleptS * 1000).rounded() / 1000, ended: ended) }
}
