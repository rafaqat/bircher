import XCTest
@testable import BircherCaptureCore

private final class FakeSource: CaptureSource, @unchecked Sendable {
    var onDeviceChange: ((String) -> Void)?
    var starts = 0
    var stops = 0
    var failsToStart = false
    private var handler: ChunkHandler?

    struct NoDevice: Error {}

    func start(_ handler: @escaping ChunkHandler) throws {
        starts += 1
        if failsToStart { throw NoDevice() }
        self.handler = handler
    }

    func stop() {
        stops += 1
        handler = nil
    }

    /// A callback of the device. A stopped device has none.
    func deliver() { handler?([0.5], 0) }

    /// A callback that the device already started when it stops, so it arrives after the stop.
    var lateCallback: () -> Void {
        let handler = handler
        return { handler?([0.5], 0) }
    }
}

private final class Rig: @unchecked Sendable {
    let source = FakeSource()
    var now = 0.0
    var delivered: [Bool] = []
    var events = Data()
    private(set) var supervisor: SourceSupervisor!

    init(track: String = "mic") {
        supervisor = SourceSupervisor(
            track: track, source: source, now: { [unowned self] in self.now },
            emitter: Emitter(write: { [unowned self] in self.events.append($0) }), log: { _ in },
            deliver: { [unowned self] _, _, afterRestart in self.delivered.append(afterRestart) },
            watchInterval: nil)
    }

    var warnings: [String] {
        String(decoding: events, as: UTF8.self).split(separator: "\n").map {
            let line = try! JSONSerialization.jsonObject(with: Data($0.utf8)) as! [String: Any]
            return "\(line["type"]!) \(line["code"]!)"
        }
    }
}

final class SourceSupervisorTests: XCTestCase {
    func testADeviceChangeRestartsTheSourceAndMarksItsFirstAudio() throws {
        let rig = Rig()
        try rig.supervisor.start()
        rig.source.deliver()
        rig.source.onDeviceChange?("new input")
        rig.supervisor.drain()
        XCTAssertEqual([rig.source.starts, rig.source.stops], [2, 1])
        XCTAssertTrue(rig.supervisor.awaitsRestart)
        rig.source.deliver()
        rig.source.deliver()
        XCTAssertEqual(rig.delivered, [false, true, false])
        XCTAssertFalse(rig.supervisor.awaitsRestart)
    }

    func testAQuietSourceRestartsAfterTwoSeconds() throws {
        let rig = Rig()
        try rig.supervisor.start()
        rig.now = 1
        rig.source.deliver()
        rig.now = 2.9
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        XCTAssertEqual(rig.source.starts, 1)
        rig.now = 3
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        XCTAssertEqual([rig.source.starts, rig.source.stops], [2, 1])
    }

    func testALostTrackWarnsOnceAndIsTriedAgainEveryTwoSeconds() throws {
        let rig = Rig(track: "system")
        try rig.supervisor.start()
        rig.source.deliver()
        rig.source.failsToStart = true
        for (time, starts) in [(2.0, 2), (3.9, 2), (4.0, 3), (6.0, 4)] {
            rig.now = time
            rig.supervisor.restartIfQuiet()
            rig.supervisor.drain()
            XCTAssertEqual(rig.source.starts, starts, "at \(time) s")
        }
        XCTAssertEqual(rig.warnings, ["warning system_lost"])

        rig.source.failsToStart = false
        rig.now = 8
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        rig.source.deliver()
        XCTAssertEqual(rig.delivered, [false, true])

        rig.source.failsToStart = true
        rig.source.onDeviceChange?("output gone")
        rig.supervisor.drain()
        XCTAssertEqual(rig.warnings, ["warning system_lost", "warning system_lost"])
    }

    func testASleepStopsTheSourceUntilTheWake() throws {
        let rig = Rig()
        try rig.supervisor.start()
        rig.source.deliver()
        let handlerOfTheRunningSource = rig.source.lateCallback
        rig.supervisor.suspend()
        XCTAssertEqual([rig.source.starts, rig.source.stops], [1, 1])

        handlerOfTheRunningSource()
        rig.source.onDeviceChange?("new input")
        rig.now = 600
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        XCTAssertEqual(rig.source.starts, 1, "nothing restarts a source that is stopped for a sleep")
        XCTAssertEqual(rig.delivered, [false], "audio that arrives during the sleep is dropped")

        rig.supervisor.resume()
        rig.supervisor.drain()
        XCTAssertEqual(rig.source.starts, 2)
        rig.source.deliver()
        XCTAssertEqual(rig.delivered, [false, true])
    }

    func testAfterTheStopNothingStartsTheSourceAndItsAudioIsDropped() throws {
        let rig = Rig()
        try rig.supervisor.start()
        rig.source.deliver()
        let handlerOfTheRunningSource = rig.source.lateCallback
        rig.supervisor.suspend()
        rig.supervisor.stop()
        rig.supervisor.resume()
        rig.source.onDeviceChange?("new input")
        rig.now = 600
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        handlerOfTheRunningSource()
        XCTAssertEqual(rig.source.starts, 1)
        XCTAssertEqual(rig.delivered, [false])
    }

    func testASourceThatDoesNotOpenIsNeverTriedAgain() {
        let rig = Rig()
        rig.source.failsToStart = true
        XCTAssertThrowsError(try rig.supervisor.start())
        rig.source.failsToStart = false
        rig.source.onDeviceChange?("new input")
        rig.supervisor.suspend()
        rig.supervisor.resume()
        rig.now = 600
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        XCTAssertEqual(rig.source.starts, 1)
        XCTAssertEqual(rig.warnings, [])
    }

    func testASourceThatEndedIsNotRestarted() throws {
        let rig = Rig()
        try rig.supervisor.start()
        rig.source.deliver()
        rig.supervisor.sourceEnded()
        rig.now = 600
        rig.supervisor.restartIfQuiet()
        rig.supervisor.drain()
        XCTAssertEqual(rig.source.starts, 1)
        XCTAssertFalse(rig.supervisor.awaitsRestart)
    }
}
