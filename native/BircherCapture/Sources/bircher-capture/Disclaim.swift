import Darwin
import Foundation

/// Re-launches this executable as its own TCC-responsible process and relays its exit code.
///
/// macOS charges microphone and system-audio permissions to the "responsible" app. An unbundled parent
/// (`tauri dev`, a terminal, an agent shell) usually has no `NSAudioCaptureUsageDescription`, so a process
/// tap silently delivers zeros. Disclaiming makes TCC read this binary's embedded Info.plist instead.
/// `responsibility_spawnattrs_setdisclaim` is private SPI, used the same way by LLDB and Chromium.
enum Disclaim {
    typealias SetDisclaim = @convention(c) (UnsafeMutablePointer<posix_spawnattr_t?>, Int32) -> Int32

    static func relaunch(arguments: [String]) -> Int32 {
        guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_spawnattrs_setdisclaim") else {
            Log.info("disclaim: SPI unavailable, running in place")
            return -1
        }
        let setDisclaim = unsafeBitCast(symbol, to: SetDisclaim.self)
        var attributes: posix_spawnattr_t?
        posix_spawnattr_init(&attributes)
        defer { posix_spawnattr_destroy(&attributes) }
        _ = setDisclaim(&attributes, 1)

        let executable = Bundle.main.executablePath ?? CommandLine.arguments[0]
        let argv = ([executable] + arguments).map { strdup($0) } + [nil]
        defer { argv.forEach { free($0) } }
        var pid: pid_t = 0
        let status = posix_spawn(&pid, executable, nil, &attributes, argv, environ)
        guard status == 0 else {
            Log.info("disclaim: posix_spawn failed (\(status)), running in place")
            return -1
        }
        for signalNumber in [SIGINT, SIGTERM] {
            signal(signalNumber, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: signalNumber)
            source.setEventHandler { kill(pid, signalNumber) }
            source.resume()
            retained.append(source)
        }
        var waitStatus: Int32 = 0
        while waitpid(pid, &waitStatus, 0) == -1 && errno == EINTR {}
        return (waitStatus & 0x7f) == 0 ? (waitStatus >> 8) & 0xff : 128 + (waitStatus & 0x7f)
    }

    private static var retained: [DispatchSourceSignal] = []
}
