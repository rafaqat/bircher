import Foundation
import IOKit
import IOKit.pwr_mgt

/// Keeps the Mac out of idle sleep while it records, and reports each real sleep (a closed lid, the Sleep
/// command) before and after it.
final class PowerMonitor {
    // <IOKit/IOMessage.h> defines these with a macro that Swift does not import.
    private static let canSystemSleep: UInt32 = 0xE000_0270
    private static let systemWillSleep: UInt32 = 0xE000_0280
    private static let systemHasPoweredOn: UInt32 = 0xE000_0300

    private let queue = DispatchQueue(label: "bircher.power")
    private let willSleep: () -> Void
    private let didWake: () -> Void
    private var assertion = IOPMAssertionID(0)
    private var rootPort = io_connect_t(0)
    private var notifyPort: IONotificationPortRef?
    private var notifier = io_object_t(0)

    /// Both run on one private queue. The Mac sleeps after `willSleep` returns.
    init(willSleep: @escaping () -> Void, didWake: @escaping () -> Void) {
        self.willSleep = willSleep
        self.didWake = didWake
    }

    func start() {
        let status = IOPMAssertionCreateWithName(
            "PreventUserIdleSystemSleep" as CFString, IOPMAssertionLevel(kIOPMAssertionLevelOn),
            "Bircher is recording a meeting" as CFString, &assertion)
        if status != kIOReturnSuccess { Log.info("power: cannot hold the idle sleep assertion (IOReturn \(status))") }

        rootPort = IORegisterForSystemPower(
            Unmanaged.passUnretained(self).toOpaque(), &notifyPort,
            { refcon, _, messageType, argument in
                guard let refcon else { return }
                Unmanaged<PowerMonitor>.fromOpaque(refcon).takeUnretainedValue()
                    .handle(messageType, argument: argument)
            }, &notifier)
        guard rootPort != 0, let notifyPort else {
            Log.info("power: cannot register for sleep notices. A sleep is not reported.")
            return
        }
        IONotificationPortSetDispatchQueue(notifyPort, queue)
    }

    /// After it returns, no notice is in progress and none follows.
    func stop() {
        queue.sync {
            if notifier != 0 { IODeregisterForSystemPower(&notifier) }
            if rootPort != 0 { IOServiceClose(rootPort) }
            if let notifyPort { IONotificationPortDestroy(notifyPort) }
            notifier = 0
            rootPort = 0
            notifyPort = nil
        }
        if assertion != 0 { IOPMAssertionRelease(assertion) }
        assertion = 0
    }

    private func handle(_ messageType: UInt32, argument: UnsafeMutableRawPointer?) {
        switch messageType {
        case Self.canSystemSleep:
            // macOS asks before an idle sleep and waits 30 s for the answer.
            IOAllowPowerChange(rootPort, Int(bitPattern: argument))
        case Self.systemWillSleep:
            willSleep()
            IOAllowPowerChange(rootPort, Int(bitPattern: argument))
        case Self.systemHasPoweredOn:
            didWake()
        default:
            break
        }
    }
}
