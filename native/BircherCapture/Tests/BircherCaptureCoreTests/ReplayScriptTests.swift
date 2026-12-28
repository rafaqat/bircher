import XCTest
@testable import BircherCaptureCore

final class ReplayScriptTests: XCTestCase {
    func testWithoutFaultsTheSourceDeliversToTheEndOfTheFile() {
        var script = ReplayScript(faults: [], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0.02))
        XCTAssertEqual(script.step(), .deliver(untilFrame: nil))
        script.delivered(frames: 1600)
        XCTAssertEqual(script.position, 1600, "the first start begins at the head of the file")
    }

    func testAChangeDropsTheLostAudioAndTakesTheNewRateAtTheRestart() {
        var script = ReplayScript(faults: [ReplayFault(at: 3, kind: .change(lost: 0.5, rate: 24_000))], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        XCTAssertEqual(script.step(), .deliver(untilFrame: 48_000))
        script.delivered(frames: 48_000)
        XCTAssertNil(script.rate)
        XCTAssertEqual(script.step(), .halt(announce: true))
        XCTAssertEqual(script.step(), .halt(announce: false), "the source announces one change once")

        XCTAssertTrue(script.start(sessionNow: 0.8))
        XCTAssertEqual(script.position, 56_000)
        XCTAssertEqual(script.rate, 24_000)
        XCTAssertEqual(script.step(), .deliver(untilFrame: nil))
    }

    func testAChangeWithoutARateKeepsTheRateOfTheChangeBeforeIt() {
        let faults = [
            ReplayFault(at: 1, kind: .change(lost: 0.5, rate: 24_000)),
            ReplayFault(at: 2, kind: .change(lost: 0.5, rate: nil)),
        ]
        var script = ReplayScript(faults: faults, frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 16_000)
        XCTAssertEqual(script.step(), .halt(announce: true))
        XCTAssertTrue(script.start(sessionNow: 1))
        script.delivered(frames: 8000)
        XCTAssertEqual(script.step(), .halt(announce: true))
        XCTAssertTrue(script.start(sessionNow: 2))
        XCTAssertEqual(script.rate, 24_000)
        XCTAssertEqual(script.position, 40_000)
    }

    func testAStallContinuesAtThePositionOfTheSessionClock() {
        var script = ReplayScript(faults: [ReplayFault(at: 2, kind: .stall)], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 32_000)
        XCTAssertEqual(script.step(), .halt(announce: false))
        XCTAssertTrue(script.start(sessionNow: 4.1))
        XCTAssertEqual(script.position, 65_600)
        XCTAssertEqual(script.step(), .deliver(untilFrame: nil))
    }

    func testAStartNeverMovesBackInTheFile() {
        // At a replay speed above 1 the file runs ahead of the session clock.
        var script = ReplayScript(faults: [ReplayFault(at: 2, kind: .stall)], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 32_000)
        XCTAssertEqual(script.step(), .halt(announce: false))
        XCTAssertTrue(script.start(sessionNow: 1.0))
        XCTAssertEqual(script.position, 32_000)
    }

    func testADeadSourceFailsEveryStart() {
        var script = ReplayScript(faults: [ReplayFault(at: 2, kind: .dead)], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 32_000)
        XCTAssertEqual(script.step(), .halt(announce: false))
        XCTAssertFalse(script.start(sessionNow: 4))
        XCTAssertFalse(script.start(sessionNow: 6))
        XCTAssertEqual(script.step(), .halt(announce: false))
    }

    func testAFaultThatAStallSkippedFiresAtOnce() {
        let faults = [ReplayFault(at: 2, kind: .stall), ReplayFault(at: 3, kind: .change(lost: 1, rate: nil))]
        var script = ReplayScript(faults: faults, frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 32_000)
        XCTAssertEqual(script.step(), .halt(announce: false))
        XCTAssertTrue(script.start(sessionNow: 4.1))
        XCTAssertEqual(script.step(), .halt(announce: true))
        XCTAssertTrue(script.start(sessionNow: 4.1))
        XCTAssertEqual(script.position, 81_600, "the change loses its audio from the position at which it fired")
    }

    func testAStartWithoutAFaultContinuesAtTheSessionClock() {
        // A wake from sleep starts the source again.
        var script = ReplayScript(faults: [], frameRate: 16_000)
        XCTAssertTrue(script.start(sessionNow: 0))
        script.delivered(frames: 16_000)
        XCTAssertTrue(script.start(sessionNow: 1.5))
        XCTAssertEqual(script.position, 24_000)
    }
}
