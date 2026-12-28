import XCTest
@testable import BircherCaptureCore

final class SourceWatchdogTests: XCTestCase {
    func testARestartIsDueTwoSecondsAfterTheLastCallback() {
        var watchdog = SourceWatchdog()
        XCTAssertFalse(watchdog.isRestartDue(at: 60), "a track that never delivered audio is not watched")
        _ = watchdog.audioArrived(at: 10)
        _ = watchdog.audioArrived(at: 10.1)
        XCTAssertFalse(watchdog.isRestartDue(at: 12.09))
        XCTAssertTrue(watchdog.isRestartDue(at: 12.1))
    }

    func testAFailedRestartIsTriedAgainEveryTwoSecondsAndWarnsOncePerLoss() {
        var watchdog = SourceWatchdog()
        _ = watchdog.audioArrived(at: 10)
        XCTAssertTrue(watchdog.isRestartDue(at: 12))
        watchdog.restarting(at: 12)
        XCTAssertTrue(watchdog.restartFailed(), "the first failed restart warns")
        XCTAssertFalse(watchdog.isRestartDue(at: 13.9))
        XCTAssertTrue(watchdog.isRestartDue(at: 14))
        watchdog.restarting(at: 14)
        XCTAssertFalse(watchdog.restartFailed(), "the same loss warns once")
        watchdog.restarting(at: 16)

        _ = watchdog.audioArrived(at: 16.2)
        XCTAssertFalse(watchdog.isRestartDue(at: 18.1))
        XCTAssertTrue(watchdog.isRestartDue(at: 18.2))
        watchdog.restarting(at: 18.2)
        XCTAssertTrue(watchdog.restartFailed(), "a loss after new audio warns again")
    }

    func testRestartsThatStartButBringNoAudioWarnOnceAfterSixSeconds() {
        var watchdog = SourceWatchdog()
        _ = watchdog.audioArrived(at: 10)
        watchdog.restarting(at: 12)
        XCTAssertFalse(watchdog.quietTooLong(at: 12), "a slow device switch does not warn")
        watchdog.restarting(at: 14)
        XCTAssertFalse(watchdog.quietTooLong(at: 14))
        watchdog.restarting(at: 16)
        XCTAssertTrue(watchdog.quietTooLong(at: 16), "6 s with no audio is a lost track")
        watchdog.restarting(at: 18)
        XCTAssertFalse(watchdog.quietTooLong(at: 18), "the same loss warns once")
        XCTAssertFalse(watchdog.restartFailed(), "a failed restart of the same loss does not warn again")

        _ = watchdog.audioArrived(at: 18.5)
        watchdog.restarting(at: 20.5)
        XCTAssertFalse(watchdog.quietTooLong(at: 20.5))
        watchdog.restarting(at: 24.5)
        XCTAssertTrue(watchdog.quietTooLong(at: 24.5), "a loss after new audio warns again")
    }

    func testATrackThatNeverDeliveredAudioCountsFromItsFirstRestart() {
        var watchdog = SourceWatchdog()
        watchdog.restarting(at: 0.4)
        watchdog.restarting(at: 2.4)
        XCTAssertFalse(watchdog.quietTooLong(at: 2.4))
        watchdog.restarting(at: 6.4)
        XCTAssertTrue(watchdog.quietTooLong(at: 6.4))
    }

    func testTheFirstAudioAfterARestartIsMarkedOnce() {
        var watchdog = SourceWatchdog()
        XCTAssertFalse(watchdog.audioArrived(at: 1))
        XCTAssertFalse(watchdog.awaitsAudioAfterRestart)
        watchdog.restarting(at: 5)
        _ = watchdog.restartFailed()
        watchdog.restarting(at: 7)
        XCTAssertTrue(watchdog.awaitsAudioAfterRestart)
        XCTAssertTrue(watchdog.audioArrived(at: 7.3))
        XCTAssertFalse(watchdog.awaitsAudioAfterRestart)
        XCTAssertFalse(watchdog.audioArrived(at: 7.4))
    }

    func testARestartBeforeTheFirstAudioIsWatchedToo() {
        var watchdog = SourceWatchdog()
        watchdog.restarting(at: 0.4)
        XCTAssertFalse(watchdog.isRestartDue(at: 2.3))
        XCTAssertTrue(watchdog.isRestartDue(at: 2.4))
    }

    func testASourceThatEndedIsNotWatchedUntilItDeliversAgain() {
        var watchdog = SourceWatchdog()
        _ = watchdog.audioArrived(at: 10)
        watchdog.sourceEnded()
        XCTAssertFalse(watchdog.isRestartDue(at: 60))
        _ = watchdog.audioArrived(at: 61)
        XCTAssertTrue(watchdog.isRestartDue(at: 63))
    }
}
