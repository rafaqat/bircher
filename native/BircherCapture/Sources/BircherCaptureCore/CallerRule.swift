import Foundation

/// Which program may start the sidecar for a command other than `check`.
///
/// macOS charges the permissions of a sidecar inside an app bundle to that app, also when another program
/// starts the sidecar as its own responsible process: the microphone, the meeting audio, the calendar and
/// the folders. So a sidecar from a release works only for the app: a sidecar with a team signature needs a parent with an app identifier and a signature from that
/// team, wherever its file is, and a sidecar inside an app bundle needs the app executable of the bundle as
/// its parent. A development build, with no team and outside a bundle, has only the permissions that the
/// user gave to it or to the program that started it, so any program may start it.
public enum CallerRule: Equatable, Sendable {
    case anyCaller
    /// `executable`: the file of the parent. `team`: the team of the parent's signature. Nil: not checked.
    case app(executable: URL?, team: String?)
    case nobody(reason: String)

    /// The code signing identifiers of the app: the release app (`identifier` in `tauri.conf.json`) and the
    /// dev app (`tauri.dev.conf.json`). The core has the same list (`Identity::BUNDLE_IDS`).
    public static let appIdentifiers = ["app.bircher.notes", "app.bircher.notes.dev"]

    /// The code requirement of a parent that may start the sidecar: one of the app identifiers, and a
    /// signature from `team`.
    public static func parentRequirement(team: String) -> String {
        let identifiers = appIdentifiers.map { "identifier \"\($0)\"" }.joined(separator: " or ")
        return "(\(identifiers)) and anchor apple generic and certificate leaf[subject.OU] = \"\(team)\""
    }

    /// The bundle `X.app` when `executable` is in `X.app/Contents/MacOS`. Names match as the file system
    /// matches them by default, without case.
    public static func enclosingApp(of executable: URL) -> URL? {
        let macOS = executable.deletingLastPathComponent()
        let contents = macOS.deletingLastPathComponent()
        let app = contents.deletingLastPathComponent()
        let inBundle = macOS.lastPathComponent.lowercased() == "macos" && contents.lastPathComponent.lowercased() == "contents"
            && app.pathExtension.lowercased() == "app"
        return inBundle ? app : nil
    }

    /// `team` is the team of the sidecar's own signature. `appInfo` is the `Info.plist` of the enclosing app.
    public static func forSidecar(at executable: URL, team: String?, appInfo: [String: Any]?) -> CallerRule {
        // The team goes into a code requirement, so it can hold only the characters of a team ID.
        let allowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789")
        if let team, team.isEmpty || !team.unicodeScalars.allSatisfy(allowed.contains) {
            return .nobody(reason: "the signature of the sidecar names a team that is not valid")
        }
        guard enclosingApp(of: executable) != nil else {
            return team == nil ? .anyCaller : .app(executable: nil, team: team)
        }
        guard let name = appInfo?["CFBundleExecutable"] as? String, !name.isEmpty, !name.contains("/"),
              name.lowercased() != executable.lastPathComponent.lowercased()
        else { return .nobody(reason: "the Info.plist of the app bundle names no app executable") }
        return .app(executable: executable.deletingLastPathComponent().appendingPathComponent(name), team: team)
    }
}
