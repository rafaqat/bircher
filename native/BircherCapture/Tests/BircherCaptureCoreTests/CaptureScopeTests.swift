import XCTest
@testable import BircherCaptureCore

private func process(
    _ objectID: UInt32, pid: Int32, _ bundleID: String, responsible: String? = nil, playing: Bool = false,
    listening: Bool = false, executable: String = "executable"
) -> AudioProcess {
    AudioProcess(
        objectID: objectID, pid: pid, bundleID: bundleID, responsibleBundleID: responsible,
        isRunningOutput: playing, isRunningInput: listening, executableName: executable)
}

private let sidecarPID: Int32 = 900

final class CaptureScopeTests: XCTestCase {
    func testAnAppHoldsItsHelpersAndNotAnAppWithALongerName() {
        let processes = [
            process(131, pid: 748, "com.google.Chrome"),
            process(122, pid: 9422, "com.google.Chrome.helper", playing: true),
            process(140, pid: 9500, "com.google.Chrome.helper.renderer"),
            process(150, pid: 9600, "com.google.ChromeBeta", playing: true),
            process(151, pid: 9601, "com.google.ChromeBeta.helper", playing: true),
            process(160, pid: 9700, "com.google"),
        ]
        let resolution = CaptureScope.apps(["com.google.Chrome"]).resolve(
            processes, names: ["com.google.Chrome": "Google Chrome"], ownPID: sidecarPID)
        XCTAssertEqual(resolution.tapped, [122, 131, 140])
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "com.google.Chrome", name: "Google Chrome", running: true, playing: true),
        ]))
    }

    func testAnAppHoldsTheProcessesItIsResponsibleFor() {
        let processes = [
            process(115, pid: 83696, "com.apple.WebKit.GPU", responsible: "com.microsoft.Outlook", playing: true),
            process(137, pid: 74913, "com.apple.WebKit.GPU", responsible: "com.apple.Safari", playing: true),
            process(138, pid: 74920, "", responsible: "com.apple.Safari", executable: "tool"),
            process(139, pid: 74930, "com.example.plugin", responsible: "com.apple.Safari.extension"),
        ]
        let resolution = CaptureScope.apps(["com.apple.Safari"]).resolve(
            processes, names: ["com.apple.Safari": "Safari"], ownPID: sidecarPID)
        XCTAssertEqual(resolution.tapped, [137, 138])
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "com.apple.Safari", name: "Safari", running: true, playing: true),
        ]))
    }

    func testTheSidecarIsNeverTapped() {
        let processes = [
            process(143, pid: 744, "com.apple.Terminal"),
            process(170, pid: sidecarPID, "app.bircher.capture", responsible: "com.apple.Terminal", playing: true),
            process(171, pid: 901, "app.bircher.capture", responsible: "com.apple.Terminal"),
        ]
        let resolution = CaptureScope.apps(["com.apple.Terminal", "app.bircher.capture"]).resolve(
            processes, names: ["com.apple.Terminal": "Terminal"], ownPID: sidecarPID)
        XCTAssertEqual(resolution.tapped, [143, 171])
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "com.apple.Terminal", name: "Terminal", running: true, playing: false),
            ScopeApp(bundleId: "app.bircher.capture", name: "app.bircher.capture", running: true, playing: false),
        ]))
    }

    func testTheReportKeepsTheGivenOrderAndASelectedAppThatDoesNotRun() {
        let processes = [
            process(131, pid: 748, "com.google.Chrome", playing: true),
            process(180, pid: 950, "com.spotify.client", playing: true),
        ]
        let names = ["us.zoom.xos": "zoom.us", "com.google.Chrome": "Google Chrome", "com.spotify.client": "Spotify"]
        let resolution = CaptureScope.apps(["us.zoom.xos", "com.google.Chrome", "com.microsoft.teams2"]).resolve(
            processes, names: names, ownPID: sidecarPID)
        XCTAssertEqual(resolution.tapped, [131])
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "us.zoom.xos", name: "us.zoom.xos", running: false, playing: false),
            ScopeApp(bundleId: "com.google.Chrome", name: "Google Chrome", running: true, playing: true),
            ScopeApp(bundleId: "com.microsoft.teams2", name: "com.microsoft.teams2", running: false, playing: false),
        ]))
    }

    func testNoSelectedAppRuns() {
        let resolution = CaptureScope.apps(["us.zoom.xos"]).resolve(
            [process(131, pid: 748, "com.google.Chrome", playing: true)], names: [:], ownPID: sidecarPID)
        XCTAssertEqual(resolution.tapped, [])
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "us.zoom.xos", name: "us.zoom.xos", running: false, playing: false),
        ]))
    }

    func testARunningAppWithoutADisplayNameIsNamedByItsBundleID() {
        let resolution = CaptureScope.apps(["com.apple.avconferenced"]).resolve(
            [process(108, pid: 829, "com.apple.avconferenced")], names: [:], ownPID: sidecarPID)
        XCTAssertEqual(resolution.report, Events.Scope(all: false, apps: [
            ScopeApp(bundleId: "com.apple.avconferenced", name: "com.apple.avconferenced", running: true, playing: false),
        ]))
    }

    func testEveryAppReportsTheAppsThatPlayNow() {
        let processes = [
            process(180, pid: 950, "com.spotify.client", playing: true),
            process(131, pid: 748, "com.google.Chrome"),
            process(122, pid: 9422, "com.google.Chrome.helper", responsible: "com.google.Chrome", playing: true),
            process(123, pid: 9423, "com.google.Chrome.helper", responsible: "com.google.Chrome", playing: true),
            process(137, pid: 74913, "com.apple.WebKit.GPU", responsible: "com.apple.Safari", playing: true),
            process(142, pid: 80250, "", responsible: "com.apple.Terminal", playing: true, executable: "afplay"),
            process(143, pid: 744, "com.apple.Terminal"),
            process(108, pid: 829, "com.apple.avconferenced", playing: true),
            process(170, pid: sidecarPID, "app.bircher.capture", playing: true),
            process(112, pid: 772, "com.apple.iBooksX"),
        ]
        let names = [
            "com.spotify.client": "Spotify", "com.google.Chrome": "Google Chrome", "com.apple.Safari": "Safari",
            "com.apple.Terminal": "Terminal", "com.apple.iBooksX": "Books",
        ]
        let resolution = CaptureScope.all.resolve(processes, names: names, ownPID: sidecarPID)
        XCTAssertNil(resolution.tapped)
        XCTAssertEqual(resolution.report, Events.Scope(all: true, apps: [
            ScopeApp(bundleId: "", name: "afplay", running: true, playing: true),
            ScopeApp(bundleId: "com.apple.avconferenced", name: "com.apple.avconferenced", running: true, playing: true),
            ScopeApp(bundleId: "com.google.Chrome", name: "Google Chrome", running: true, playing: true),
            ScopeApp(bundleId: "com.apple.Safari", name: "Safari", running: true, playing: true),
            ScopeApp(bundleId: "com.spotify.client", name: "Spotify", running: true, playing: true),
        ]))
    }

    func testAppListHoldsTheRegularAppsAndTheOtherAppsWithAnAudioProcess() {
        let regular = [
            "us.zoom.xos", "com.google.Chrome", "app.bircher.notes", "net.whatsapp.WhatsApp", "com.apple.Terminal",
            "com.example.my_app",
        ]
        let processes = [
            process(122, pid: 9422, "com.google.Chrome.helper", responsible: "com.google.Chrome", playing: true),
            process(121, pid: 35216, "com.apple.WebKit.GPU", responsible: "app.bircher.notes", playing: true),
            process(108, pid: 829, "com.apple.avconferenced"),
            process(144, pid: 64613, "com.apple.SiriNCService", responsible: "com.apple.Siri"),
            process(141, pid: 79595, "net.whatsapp.WhatsApp.ServiceExtension"),
            process(142, pid: 80250, "", responsible: "com.apple.Terminal", playing: true, executable: "node"),
            process(114, pid: 8103, "", playing: true, executable: "node"),
            process(170, pid: sidecarPID, "app.bircher.capture", playing: true),
            process(171, pid: 901, "app.bircher.capture", playing: true),
            process(172, pid: 902, "com.example.other_app", playing: true),
        ]
        let names = [
            "us.zoom.xos": "zoom.us", "com.google.Chrome": "Google Chrome", "app.bircher.notes": "Bircher",
            "net.whatsapp.WhatsApp": "\u{200E}WhatsApp", "com.apple.Terminal": "Terminal", "com.apple.Siri": "Siri",
            "com.example.my_app": "My App",
        ]
        let list = Events.Apps(
            regular: regular, processes: processes, names: names, ownPID: sidecarPID,
            hidden: ["app.bircher.notes", "app.bircher.capture"])
        XCTAssertEqual(list.apps, [
            ListedApp(bundleId: "com.apple.avconferenced", name: "com.apple.avconferenced", playing: false),
            ListedApp(bundleId: "com.google.Chrome", name: "Google Chrome", playing: true),
            ListedApp(bundleId: "com.apple.Siri", name: "Siri", playing: false),
            ListedApp(bundleId: "com.apple.Terminal", name: "Terminal", playing: true),
            ListedApp(bundleId: "net.whatsapp.WhatsApp", name: "\u{200E}WhatsApp", playing: false),
            ListedApp(bundleId: "us.zoom.xos", name: "zoom.us", playing: false),
        ])
    }

    func testMicListHoldsTheDockAppsThatUseAMicrophone() {
        let processes = [
            // The Siri service listens all the time. It is not an app with a Dock icon.
            process(101, pid: 600, "com.apple.CoreSpeech", listening: true, executable: "corespeechd"),
            process(122, pid: 9422, "com.google.Chrome.helper", responsible: "com.google.Chrome", playing: true, listening: true),
            process(131, pid: 748, "com.google.Chrome"),
            process(140, pid: 700, "us.zoom.xos", playing: true, listening: true),
            process(150, pid: 710, "com.spotify.client", playing: true),
            process(160, pid: 720, "com.apple.WebKit.GPU", responsible: "app.bircher.notes", listening: true),
            process(170, pid: sidecarPID, "app.bircher.capture", listening: true),
            process(180, pid: 730, "", responsible: "com.apple.Terminal", listening: true, executable: "ffmpeg"),
            process(190, pid: 740, "com.microsoft.teams2.helper", listening: true),
        ]
        let names = ["us.zoom.xos": "zoom.us", "com.google.Chrome": "Google Chrome", "com.spotify.client": "Spotify"]
        let regular: Set = [
            "com.google.Chrome", "us.zoom.xos", "com.spotify.client", "app.bircher.notes", "com.apple.Terminal",
            "com.microsoft.teams2",
        ]
        let list = Events.Mic(
            regular: regular, processes: processes, names: names, ownPID: sidecarPID,
            hidden: ["app.bircher.notes", "app.bircher.capture"])
        XCTAssertEqual(list.apps, [
            // A helper with no responsible app counts for the app whose bundle ID starts its own.
            MicApp(bundleId: "com.microsoft.teams2", name: "com.microsoft.teams2"),
            MicApp(bundleId: "com.google.Chrome", name: "Google Chrome"),
            MicApp(bundleId: "us.zoom.xos", name: "zoom.us"),
        ])
    }

    func testMicListIsEmptyWhenNoDockAppListens() {
        let processes = [
            process(101, pid: 600, "com.apple.CoreSpeech", listening: true, executable: "corespeechd"),
            process(140, pid: 700, "us.zoom.xos", playing: true),
        ]
        let list = Events.Mic(
            regular: ["us.zoom.xos"], processes: processes, names: [:], ownPID: sidecarPID, hidden: [])
        XCTAssertEqual(list.apps, [])
    }

    func testSystemAppsArgument() {
        XCTAssertEqual(CaptureScope(systemApps: nil), .all)
        XCTAssertEqual(
            CaptureScope(systemApps: "us.zoom.xos,com.google.Chrome"), .apps(["us.zoom.xos", "com.google.Chrome"]))
        XCTAssertEqual(CaptureScope(systemApps: "com.a-b.C9,com.a-b.C9"), .apps(["com.a-b.C9"]))
    }

    func testSystemAppsArgumentWithAnInvalidBundleID() {
        let arguments = [
            "",
            "us.zoom.xos,",
            "us.zoom.xos,,com.google.Chrome",
            ".com.google.Chrome",
            "-com.google.Chrome",
            "com.google.Chrome helper",
            "com.google.Chrome/../x",
            "com.google.Chrome_helper",
            "com.gøøgle.Chrome",
            "us.zoom.xos, com.google.Chrome",
            String(repeating: "a", count: 256),
            (1...33).map { "com.example.app\($0)" }.joined(separator: ","),
        ]
        for argument in arguments {
            XCTAssertNil(CaptureScope(systemApps: argument), argument)
        }
    }

    func testSystemAppsArgumentAtTheLimits() {
        let longest = String(repeating: "a", count: 255)
        XCTAssertEqual(CaptureScope(systemApps: longest), .apps([longest]))
        let most = (1...32).map { "com.example.app\($0)" }
        XCTAssertEqual(CaptureScope(systemApps: most.joined(separator: ",")), .apps(most))
    }
}
