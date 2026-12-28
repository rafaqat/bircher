import Darwin
import Foundation
import BircherCaptureCore
import Security

/// Checks the program that started this process against `CallerRule`. The paths come from the kernel, not
/// from the arguments or the environment, which the caller sets.
enum Caller {
    /// Nil when this process may run a command for its parent. Else the reason why it may not.
    static func refusal() -> String? {
        guard let executable = program(of: getpid()) else { return "cannot read the path of the sidecar" }
        guard let signature = ownSignature() else { return "cannot read the signature of the sidecar" }
        let info = CallerRule.enclosingApp(of: executable).flatMap {
            NSDictionary(contentsOf: $0.appendingPathComponent("Contents/Info.plist")) as? [String: Any]
        }
        switch CallerRule.forSidecar(at: executable, team: signature.team, appInfo: info) {
        case .anyCaller:
            return nil
        case .nobody(let reason):
            return reason
        case .app(let app, let team):
            let parent = getppid()
            guard let parentProgram = program(of: parent) else { return "cannot read the program of the parent process" }
            if let app, !sameFile(parentProgram, app) {
                return "the parent process is \(parentProgram.path). Only \(app.path) can start the sidecar"
            }
            return team.flatMap { signatureRefusal(parent: parent, program: parentProgram, team: $0) }
        }
    }

    private static func program(of process: pid_t) -> URL? {
        var buffer = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        guard proc_pidpath(process, &buffer, UInt32(buffer.count)) > 0 else { return nil }
        return URL(fileURLWithPath: String(cString: buffer)).resolvingSymlinksInPath()
    }

    private static func sameFile(_ a: URL, _ b: URL) -> Bool {
        var first = stat()
        var second = stat()
        guard stat(a.path, &first) == 0, stat(b.path, &second) == 0 else { return false }
        return first.st_dev == second.st_dev && first.st_ino == second.st_ino
    }

    private struct Signature {
        /// Nil for an ad hoc signature.
        let team: String?
    }

    /// Nil when the running code does not match its file, or when the signature has no team and is not ad
    /// hoc. The file can change while the sidecar runs, so the running code is checked first.
    private static func ownSignature() -> Signature? {
        var running: SecCode?
        var file: SecStaticCode?
        var information: CFDictionary?
        guard SecCodeCopySelf([], &running) == errSecSuccess, let running,
              SecCodeCheckValidity(running, [], nil) == errSecSuccess,
              SecCodeCopyStaticCode(running, [], &file) == errSecSuccess, let file,
              SecCodeCopySigningInformation(file, SecCSFlags(rawValue: kSecCSSigningInformation), &information) == errSecSuccess,
              let facts = information as? [String: Any]
        else { return nil }
        if let team = facts[kSecCodeInfoTeamIdentifier as String] as? String { return Signature(team: team) }
        let flags = (facts[kSecCodeInfoFlags as String] as? NSNumber)?.uint32Value ?? 0
        return flags & SecCodeSignatureFlags.adhoc.rawValue != 0 ? Signature(team: nil) : nil
    }

    /// The parent must have an identifier of the app and a signature from `team`.
    private static func signatureRefusal(parent: pid_t, program: URL, team: String) -> String? {
        let text = CallerRule.parentRequirement(team: team)
        var requirement: SecRequirement?
        var parentCode: SecCode?
        guard SecRequirementCreateWithString(text as CFString, [], &requirement) == errSecSuccess, let requirement,
              SecCodeCopyGuestWithAttributes(nil, [kSecGuestAttributePid: parent] as CFDictionary, [], &parentCode) == errSecSuccess,
              let parentCode
        else { return "cannot read the signature of the parent process" }
        let status = SecCodeCheckValidity(parentCode, [], requirement)
        return status == errSecSuccess
            ? nil : "the parent process \(program.path) does not have the signature of the app (status \(status))"
    }
}
