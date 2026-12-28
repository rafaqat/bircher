import XCTest
@testable import BircherCaptureCore

final class CallerRuleTests: XCTestCase {
    private let bundled = URL(fileURLWithPath: "/Applications/Bircher.app/Contents/MacOS/bircher-capture")
    private let app = URL(fileURLWithPath: "/Applications/Bircher.app/Contents/MacOS/bircher")
    private let development = URL(fileURLWithPath: "/work/bircher/native/BircherCapture/.build/release/bircher-capture")
    private let info: [String: Any] = ["CFBundleExecutable": "bircher"]

    func testASidecarWithATeamSignatureRecordsOnlyForTheAppOfThatTeam() {
        XCTAssertEqual(CallerRule.forSidecar(at: bundled, team: "AB12CD34EF", appInfo: info), .app(executable: app, team: "AB12CD34EF"))
        // A copy or a hard link outside the bundle keeps the signature.
        XCTAssertEqual(
            CallerRule.forSidecar(at: URL(fileURLWithPath: "/tmp/copy"), team: "AB12CD34EF", appInfo: nil),
            .app(executable: nil, team: "AB12CD34EF"))
    }

    func testTheParentIsTheReleaseAppOrTheDevAppOfTheTeam() {
        XCTAssertEqual(
            CallerRule.parentRequirement(team: "AB12CD34EF"),
            "(identifier \"app.bircher.notes\" or identifier \"app.bircher.notes.dev\") and anchor apple generic"
                + " and certificate leaf[subject.OU] = \"AB12CD34EF\"")
    }

    func testASidecarInAnAppBundleRecordsOnlyForTheAppExecutable() {
        XCTAssertEqual(CallerRule.forSidecar(at: bundled, team: nil, appInfo: info), .app(executable: app, team: nil))
        let otherCase = URL(fileURLWithPath: "/Applications/Bircher.APP/contents/macos/bircher-capture")
        XCTAssertEqual(
            CallerRule.forSidecar(at: otherCase, team: nil, appInfo: info),
            .app(executable: URL(fileURLWithPath: "/Applications/Bircher.APP/contents/macos/bircher"), team: nil))
    }

    func testADevelopmentSidecarRecordsForAnyProgram() {
        for path in [development.path, "/tmp/Contents/MacOS/bircher-capture", "/Bircher.app/bircher-capture"] {
            XCTAssertEqual(CallerRule.forSidecar(at: URL(fileURLWithPath: path), team: nil, appInfo: nil), .anyCaller, path)
        }
    }

    func testASidecarWithNoUsableRuleRecordsForNobody() {
        let noExecutable = CallerRule.nobody(reason: "the Info.plist of the app bundle names no app executable")
        let badInfo: [[String: String]?] = [nil, [:], ["CFBundleExecutable": "bircher-capture"], ["CFBundleExecutable": "../../evil"]]
        for appInfo in badInfo {
            XCTAssertEqual(CallerRule.forSidecar(at: bundled, team: "AB12CD34EF", appInfo: appInfo), noExecutable, "\(String(describing: appInfo))")
            XCTAssertEqual(CallerRule.forSidecar(at: bundled, team: nil, appInfo: appInfo), noExecutable, "\(String(describing: appInfo))")
        }
        for team in ["", "X\" or anchor apple or \"", "TEAM ID"] {
            XCTAssertEqual(
                CallerRule.forSidecar(at: development, team: team, appInfo: nil),
                .nobody(reason: "the signature of the sidecar names a team that is not valid"), team)
        }
    }
}
