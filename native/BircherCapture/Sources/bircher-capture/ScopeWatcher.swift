import AppKit
import CoreAudio
import Foundation
import BircherCaptureCore

/// macOS holds one process responsible for each process: Safari for the WebKit process that plays its audio.
/// `responsibility_get_pid_responsible_for_pid` is private SPI, so it is looked up at run time. Without it, an
/// app holds only the processes that carry its bundle ID.
enum Responsibility {
    private typealias Lookup = @convention(c) (pid_t) -> pid_t

    private static let lookup: Lookup? = dlsym(
        UnsafeMutableRawPointer(bitPattern: -2), "responsibility_get_pid_responsible_for_pid"
    ).map { unsafeBitCast($0, to: Lookup.self) }

    /// Nil when the process is responsible for itself, or when macOS does not say.
    static func pid(for pid: pid_t) -> pid_t? {
        guard let responsible = lookup?(pid), responsible > 0, responsible != pid else { return nil }
        return responsible
    }
}

/// The Core Audio process objects that exist now, and the display names of their apps by bundle ID.
struct AudioProcessSnapshot {
    var processes: [AudioProcess] = []
    var names: [String: String] = [:]
    /// The bundle IDs of the apps with a Dock icon that own a process of `processes` or are responsible for one.
    var regular: Set<String> = []

    static func objects() throws -> [AudioObjectID] {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyProcessObjectList, mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain)
        var size: UInt32 = 0
        try check(AudioObjectGetPropertyDataSize(.system, &addr, 0, nil, &size), "read the size of the process list")
        var objects = [AudioObjectID](
            repeating: AudioObjectID(kAudioObjectUnknown), count: Int(size) / MemoryLayout<AudioObjectID>.size)
        try check(AudioObjectGetPropertyData(.system, &addr, 0, nil, &size, &objects), "read the process list")
        return Array(objects.prefix(Int(size) / MemoryLayout<AudioObjectID>.size))
    }

    /// A process can end between the read of the list and the read of its properties. It is then left out.
    init(objects: [AudioObjectID]) {
        let found = objects.compactMap { object -> (object: AudioObjectID, pid: pid_t, bundleID: String)? in
            guard let pid = try? object.read(kAudioProcessPropertyPID, initial: pid_t(-1)), pid > 0 else { return nil }
            return (object, pid, (try? object.readString(kAudioProcessPropertyBundleID)) ?? "")
        }
        let bundleIDs = Dictionary(found.map { ($0.pid, $0.bundleID) }, uniquingKeysWith: { first, _ in first })
        for (object, pid, bundleID) in found {
            note(NSRunningApplication(processIdentifier: pid))
            var responsibleBundleID: String?
            if let responsible = Responsibility.pid(for: pid) {
                let app = NSRunningApplication(processIdentifier: responsible)
                note(app)
                responsibleBundleID = [app?.bundleIdentifier, bundleIDs[responsible]].compactMap { $0 }.first { !$0.isEmpty }
            }
            let playing = (try? object.read(kAudioProcessPropertyIsRunningOutput, initial: UInt32(0))) ?? 0
            let listening = (try? object.read(kAudioProcessPropertyIsRunningInput, initial: UInt32(0))) ?? 0
            processes.append(AudioProcess(
                objectID: object, pid: pid, bundleID: bundleID, responsibleBundleID: responsibleBundleID,
                isRunningOutput: playing != 0, isRunningInput: listening != 0,
                executableName: Self.executableName(pid)))
        }
    }

    mutating func note(_ app: NSRunningApplication?) {
        guard let app, let bundleID = app.bundleIdentifier else { return }
        if app.activationPolicy == .regular { regular.insert(bundleID) }
        guard let name = app.localizedName, names[bundleID] == nil else { return }
        names[bundleID] = name
    }

    private static func executableName(_ pid: pid_t) -> String {
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { return "pid \(pid)" }
        return URL(fileURLWithPath: String(cString: path)).lastPathComponent
    }
}

/// Follows the Core Audio process list. It calls `onChange` with the processes at the start, and again when
/// the list changes or a process starts or stops to play or to listen. The calls run one after the other.
final class AudioProcessWatcher {
    private let name: String
    private let queue: DispatchQueue
    private var listener: AudioObjectPropertyListenerBlock?
    private var watched: Set<AudioObjectID> = []
    private var refreshIsQueued = false
    private var onChange: ((AudioProcessSnapshot) -> Void)?

    /// `name` starts each log line.
    init(name: String) {
        self.name = name
        queue = DispatchQueue(label: "bircher.\(name)")
    }

    func start(onChange: @escaping (AudioProcessSnapshot) -> Void) {
        queue.sync {
            self.onChange = onChange
            let listener: AudioObjectPropertyListenerBlock = { [weak self] _, _ in self?.queueRefresh() }
            self.listener = listener
            var addr = Self.processList
            let status = AudioObjectAddPropertyListenerBlock(.system, &addr, queue, listener)
            if status != noErr { Log.info("\(name): cannot listen for audio processes (OSStatus \(status))") }
            refresh()
        }
    }

    func stop() {
        queue.sync {
            guard let listener else { return }
            var addr = Self.processList
            AudioObjectRemovePropertyListenerBlock(.system, &addr, queue, listener)
            for object in watched {
                var addr = Self.anyProperty
                AudioObjectRemovePropertyListenerBlock(object, &addr, queue, listener)
            }
            watched = []
            self.listener = nil
        }
    }

    private static let processList = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyProcessObjectList, mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain)
    /// A listener for `kAudioProcessPropertyIsRunningOutput` alone is never called on macOS 26.1. When a
    /// process starts or stops output there, Core Audio reports `kAudioProcessPropertyIsRunning` and
    /// `kAudioProcessPropertyDevices`, also when the process already runs input. So the watcher listens for
    /// every property of a process object.
    private static let anyProperty = AudioObjectPropertyAddress(
        mSelector: kAudioObjectPropertySelectorWildcard, mScope: kAudioObjectPropertyScopeWildcard,
        mElement: kAudioObjectPropertyElementWildcard)

    /// Runs on `queue`. One change arrives as several calls, which wait in the queue one after the other. The
    /// refresh goes behind them, so they share it.
    private func queueRefresh() {
        guard !refreshIsQueued else { return }
        refreshIsQueued = true
        queue.async { [weak self] in
            self?.refreshIsQueued = false
            self?.refresh()
        }
    }

    /// Runs on `queue`. A listener that fires after `stop` finds no listener and does nothing.
    private func refresh() {
        guard let listener else { return }
        let objects: [AudioObjectID]
        do {
            objects = try AudioProcessSnapshot.objects()
        } catch {
            Log.info("\(name): \(error)")
            return
        }
        // Listen before the read of the properties, so a process that starts to play in between is not missed.
        for object in objects where !watched.contains(object) {
            var addr = Self.anyProperty
            AudioObjectAddPropertyListenerBlock(object, &addr, queue, listener)
        }
        watched = Set(objects)
        onChange?(AudioProcessSnapshot(objects: objects))
    }
}

/// Follows the audio processes during one recording. It emits `scope` when the report changes, and it hands
/// the process objects of the selected apps to `onTapChange` at the start and when they change.
final class ScopeWatcher {
    private let scope: CaptureScope
    private let emitter: Emitter
    private let processes = AudioProcessWatcher(name: "scope")
    /// Read and written only in the calls of `processes`.
    private var resolution: ScopeResolution?

    init(scope: CaptureScope, emitter: Emitter) {
        self.scope = scope
        self.emitter = emitter
    }

    func start(onTapChange: @escaping ([AudioObjectID]) -> Void) {
        processes.start { [self] snapshot in
            let next = scope.resolve(snapshot.processes, names: snapshot.names, ownPID: getpid())
            let previous = resolution
            resolution = next
            if next.report != previous?.report { emitter.emit(next.report) }
            if let tapped = next.tapped, tapped != previous?.tapped { onTapChange(tapped) }
        }
    }

    func stop() { processes.stop() }
}

/// `bircher-capture mic`: follows which apps use a microphone, for the prompt that offers to record a call.
/// It emits `mic` at the start and each time the list changes. It reads which processes take audio from an
/// input device. It opens no device and reads no sound, so it needs no permission of macOS. It ends when
/// stdin ends, or on SIGINT or SIGTERM.
func watchMic(emitter: Emitter) async -> Int32 {
    let hidden = hiddenBundleIDs
    let processes = AudioProcessWatcher(name: "mic")
    var reported: Events.Mic?
    processes.start { snapshot in
        let next = Events.Mic(
            regular: snapshot.regular, processes: snapshot.processes, names: snapshot.names, ownPID: getpid(),
            hidden: hidden)
        if next != reported {
            reported = next
            emitter.emit(next)
        }
    }
    await endOfInput()
    processes.stop()
    return 0
}

/// Returns when stdin ends, or on SIGINT or SIGTERM. The parent closes stdin when it ends, also after a crash.
private func endOfInput() async {
    let (stream, continuation) = AsyncStream<Void>.makeStream()
    Thread.detachNewThread {
        while readLine() != nil {}
        continuation.yield()
    }
    let sources = [SIGINT, SIGTERM].map { number in
        signal(number, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: number)
        source.setEventHandler { continuation.yield() }
        source.resume()
        return source
    }
    var iterator = stream.makeAsyncIterator()
    await iterator.next()
    sources.forEach { $0.cancel() }
}
