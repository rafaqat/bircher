import XCTest
@testable import BircherCaptureCore

private final class Sink: @unchecked Sendable {
    var data = Data()
}

final class EventsTests: XCTestCase {
    func testPauseResumeAndPrivateGapLines() throws {
        let sink = Sink()
        let emitter = Emitter(write: { sink.data.append($0) })
        emitter.emit(Events.Pause(t: 41.2049, reason: .private))
        emitter.emit(Events.Resume(t: 63.05))
        emitter.emit(Events.GapEvent(track: "mic", gap: Gap(start: 41.2049, end: 63.05, reason: .private)))
        let lines = try String(decoding: sink.data, as: UTF8.self).split(separator: "\n").map {
            try JSONSerialization.jsonObject(with: Data($0.utf8)) as! NSDictionary
        }
        XCTAssertEqual(lines, [
            ["type": "pause", "t": 41.205, "reason": "private"],
            ["type": "resume", "t": 63.05],
            ["type": "gap", "track": "mic", "start": 41.205, "end": 63.05, "reason": "private"],
        ])
    }

    func testSleepLine() throws {
        let sink = Sink()
        let emitter = Emitter(write: { sink.data.append($0) })
        emitter.emit(Events.Sleep(SystemSleep(t: 812.4004, sleptS: 95.2496, ended: false)))
        emitter.emit(Events.Sleep(SystemSleep(t: 20, sleptS: 28_800.5, ended: true)))
        let lines = try String(decoding: sink.data, as: UTF8.self).split(separator: "\n").map {
            try JSONSerialization.jsonObject(with: Data($0.utf8)) as! NSDictionary
        }
        XCTAssertEqual(lines, [
            ["type": "sleep", "t": 812.4, "sleptS": 95.25, "ended": false],
            ["type": "sleep", "t": 20, "sleptS": 28_800.5, "ended": true],
        ])
    }

    func testScopeAndAppsLines() throws {
        let sink = Sink()
        let emitter = Emitter(write: { sink.data.append($0) })
        let processes = [
            AudioProcess(
                objectID: 122, pid: 9422, bundleID: "com.google.Chrome.helper", responsibleBundleID: "com.google.Chrome",
                isRunningOutput: true, executableName: "Google Chrome Helper"),
        ]
        let names = ["com.google.Chrome": "Google Chrome", "us.zoom.xos": "zoom.us"]
        emitter.emit(CaptureScope.apps(["us.zoom.xos", "com.google.Chrome"]).resolve(processes, names: names, ownPID: 1).report)
        emitter.emit(CaptureScope.all.resolve(processes, names: names, ownPID: 1).report)
        emitter.emit(Events.Apps(regular: ["us.zoom.xos"], processes: processes, names: names, ownPID: 1, hidden: []))
        let listening = [
            AudioProcess(
                objectID: 122, pid: 9422, bundleID: "com.google.Chrome.helper", responsibleBundleID: "com.google.Chrome",
                isRunningOutput: true, isRunningInput: true, executableName: "Google Chrome Helper"),
        ]
        emitter.emit(Events.Mic(regular: ["com.google.Chrome"], processes: listening, names: names, ownPID: 1, hidden: []))
        emitter.emit(Events.Mic(regular: ["com.google.Chrome"], processes: processes, names: names, ownPID: 1, hidden: []))
        let lines = try String(decoding: sink.data, as: UTF8.self).split(separator: "\n").map {
            try JSONSerialization.jsonObject(with: Data($0.utf8)) as! NSDictionary
        }
        XCTAssertEqual(lines, [
            ["type": "scope", "all": false, "apps": [
                ["bundleId": "us.zoom.xos", "name": "us.zoom.xos", "running": false, "playing": false],
                ["bundleId": "com.google.Chrome", "name": "Google Chrome", "running": true, "playing": true],
            ]],
            ["type": "scope", "all": true, "apps": [
                ["bundleId": "com.google.Chrome", "name": "Google Chrome", "running": true, "playing": true],
            ]],
            ["type": "apps", "apps": [
                ["bundleId": "com.google.Chrome", "name": "Google Chrome", "playing": true],
                ["bundleId": "us.zoom.xos", "name": "zoom.us", "playing": false],
            ]],
            ["type": "mic", "apps": [["bundleId": "com.google.Chrome", "name": "Google Chrome"]]],
            ["type": "mic", "apps": []],
        ])
    }
}
