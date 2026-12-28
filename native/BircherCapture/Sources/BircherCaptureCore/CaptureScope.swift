import Foundation

/// What the system track holds: every app, or the apps of `--system-apps` (docs/capture-protocol.md,
/// "Capture scope").
public enum CaptureScope: Equatable, Sendable {
    case all
    /// Bundle IDs in the order given, each one once.
    case apps([String])

    public static let maxApps = 32

    /// `argument` is the value of `--system-apps`, or nil without the option. The result is nil when a bundle
    /// ID is not valid or the list holds more than `maxApps` apps.
    public init?(systemApps argument: String?) {
        guard let argument else {
            self = .all
            return
        }
        var bundleIDs: [String] = []
        for bundleID in argument.components(separatedBy: ",") where !bundleIDs.contains(bundleID) {
            guard Self.isBundleID(bundleID) else { return nil }
            bundleIDs.append(bundleID)
        }
        guard bundleIDs.count <= Self.maxApps else { return nil }
        self = .apps(bundleIDs)
    }

    /// The protocol's bundle ID: 1 to 255 characters from `A-Z`, `a-z`, `0-9`, `.` and `-`, not starting with
    /// `-` or `.`. So a bundle ID is safe as a command-line argument and never reads as an option.
    static func isBundleID(_ value: String) -> Bool {
        let bytes = Array(value.utf8)
        guard (1...255).contains(bytes.count), bytes[0] != UInt8(ascii: "-"), bytes[0] != UInt8(ascii: ".") else {
            return false
        }
        return bytes.allSatisfy { byte in
            switch byte {
            case UInt8(ascii: "A")...UInt8(ascii: "Z"), UInt8(ascii: "a")...UInt8(ascii: "z"),
                 UInt8(ascii: "0")...UInt8(ascii: "9"), UInt8(ascii: "."), UInt8(ascii: "-"):
                true
            default:
                false
            }
        }
    }
}

/// One Core Audio process object: a process that is a client of the audio system.
public struct AudioProcess: Equatable, Sendable {
    public let objectID: UInt32
    public let pid: Int32
    /// Empty when the process has no bundle ID, as for a command-line tool.
    public let bundleID: String
    /// The bundle ID of the process that macOS holds responsible for this one. Nil when that is the process
    /// itself or is not known.
    public let responsibleBundleID: String?
    public let isRunningOutput: Bool
    /// The process reads from an input device now: a microphone.
    public let isRunningInput: Bool
    public let executableName: String

    public init(
        objectID: UInt32, pid: Int32, bundleID: String, responsibleBundleID: String?, isRunningOutput: Bool,
        isRunningInput: Bool = false, executableName: String
    ) {
        self.objectID = objectID
        self.pid = pid
        self.bundleID = bundleID
        self.responsibleBundleID = responsibleBundleID
        self.isRunningOutput = isRunningOutput
        self.isRunningInput = isRunningInput
        self.executableName = executableName
    }

    /// The app a list shows this process under: the app that is responsible for it, or else its own bundle ID.
    /// Nil for a process without a bundle ID.
    var app: String? {
        bundleID.isEmpty ? nil : responsibleBundleID ?? bundleID
    }

    func belongs(to app: String) -> Bool {
        bundleID == app || bundleID.hasPrefix(app + ".") || responsibleBundleID == app
    }
}

/// One app of the `scope` event.
public struct ScopeApp: Encodable, Equatable, Sendable {
    public let bundleId: String
    public let name: String
    public let running: Bool
    public let playing: Bool
    public init(bundleId: String, name: String, running: Bool, playing: Bool) {
        self.bundleId = bundleId
        self.name = name
        self.running = running
        self.playing = playing
    }
}

/// A scope applied to the audio processes that run now.
public struct ScopeResolution: Equatable, Sendable {
    /// The process objects of the selected apps, in ascending order. Nil with `all`: the tap then holds every
    /// process except the sidecar.
    public let tapped: [UInt32]?
    public let report: Events.Scope
}

extension CaptureScope {
    /// `names` maps a bundle ID to the display name of the app.
    public func resolve(_ processes: [AudioProcess], names: [String: String], ownPID: Int32) -> ScopeResolution {
        let processes = processes.filter { $0.pid != ownPID }
        switch self {
        case .all:
            var apps: [ScopeApp] = []
            for process in processes where process.isRunningOutput {
                let app = process.app.map { ScopeApp(bundleId: $0, name: names[$0] ?? $0, running: true, playing: true) }
                    ?? ScopeApp(bundleId: "", name: process.executableName, running: true, playing: true)
                if !apps.contains(app) { apps.append(app) }
            }
            apps.sort { inListOrder(($0.name, $0.bundleId), ($1.name, $1.bundleId)) }
            return ScopeResolution(tapped: nil, report: Events.Scope(all: true, apps: apps))
        case .apps(let bundleIDs):
            var tapped: Set<UInt32> = []
            let apps = bundleIDs.map { app in
                let held = processes.filter { $0.belongs(to: app) }
                tapped.formUnion(held.map(\.objectID))
                return ScopeApp(
                    bundleId: app, name: held.isEmpty ? app : names[app] ?? app, running: !held.isEmpty,
                    playing: held.contains(where: \.isRunningOutput))
            }
            return ScopeResolution(tapped: tapped.sorted(), report: Events.Scope(all: false, apps: apps))
        }
    }
}

/// One app of the `apps` event.
public struct ListedApp: Encodable, Equatable, Sendable {
    public let bundleId: String
    public let name: String
    public let playing: Bool
    public init(bundleId: String, name: String, playing: Bool) {
        self.bundleId = bundleId
        self.name = name
        self.playing = playing
    }
}

extension Events.Apps {
    /// The apps a user can choose for `--system-apps`: the `regular` apps, then the app of each audio process
    /// that belongs to none of the apps before it. Leaves out the `hidden` apps, the sidecar's process, and a
    /// bundle ID that `--system-apps` does not accept.
    public init(regular: [String], processes: [AudioProcess], names: [String: String], ownPID: Int32, hidden: Set<String>) {
        let processes = processes.filter { process in
            process.pid != ownPID && !hidden.contains(where: process.belongs(to:))
        }
        var bundleIDs: [String] = []
        for bundleID in regular where !bundleIDs.contains(bundleID) && !hidden.contains(bundleID) {
            bundleIDs.append(bundleID)
        }
        for process in processes where !bundleIDs.contains(where: process.belongs(to:)) {
            if let app = process.app { bundleIDs.append(app) }
        }
        apps = bundleIDs.filter(CaptureScope.isBundleID).map { app in
            ListedApp(
                bundleId: app, name: names[app] ?? app,
                playing: processes.contains { $0.belongs(to: app) && $0.isRunningOutput })
        }.sorted { inListOrder(($0.name, $0.bundleId), ($1.name, $1.bundleId)) }
    }
}

/// One app of the `mic` event.
public struct MicApp: Encodable, Equatable, Sendable {
    public let bundleId: String
    public let name: String
    public init(bundleId: String, name: String) {
        self.bundleId = bundleId
        self.name = name
    }
}

extension Events.Mic {
    /// The `regular` apps (the apps with a Dock icon) that hold a process which reads from a microphone now.
    /// Leaves out the `hidden` apps, the sidecar's process, and a process without a bundle ID: a command-line
    /// tool that listens in a terminal is not a call. A service of macOS that listens all the time, as
    /// `corespeechd` does for Siri, is not a regular app and belongs to none, so it is never in the list.
    /// An app with a bundle ID that `--system-apps` does not accept is left out, as in the `apps` event.
    public init(regular: Set<String>, processes: [AudioProcess], names: [String: String], ownPID: Int32, hidden: Set<String>) {
        let listening = processes.filter { $0.isRunningInput && $0.pid != ownPID && !$0.bundleID.isEmpty }
        apps = regular.subtracting(hidden)
            .filter { app in CaptureScope.isBundleID(app) && listening.contains { $0.belongs(to: app) } }
            .map { MicApp(bundleId: $0, name: names[$0] ?? $0) }
            .sorted { inListOrder(($0.name, $0.bundleId), ($1.name, $1.bundleId)) }
    }
}

/// The order of an app list: by name as Finder sorts names, then by bundle ID.
private func inListOrder(_ a: (name: String, bundleID: String), _ b: (name: String, bundleID: String)) -> Bool {
    switch a.name.localizedStandardCompare(b.name) {
    case .orderedAscending: true
    case .orderedDescending: false
    case .orderedSame: a.bundleID < b.bundleID
    }
}
