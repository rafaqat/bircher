import AVFoundation
import CoreAudio
import Foundation
import BircherCaptureCore

struct CoreAudioError: Error, CustomStringConvertible {
    let operation: String
    let status: OSStatus
    var description: String { "\(operation) failed (OSStatus \(status))" }
}

func check(_ status: OSStatus, _ operation: String) throws {
    guard status == noErr else { throw CoreAudioError(operation: operation, status: status) }
}

private func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(
        mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
}

extension AudioObjectID {
    static let system = AudioObjectID(kAudioObjectSystemObject)

    func read<T: BitwiseCopyable>(_ selector: AudioObjectPropertySelector, initial: T) throws -> T {
        var addr = address(selector)
        var size = UInt32(MemoryLayout<T>.size)
        var value = initial
        try check(AudioObjectGetPropertyData(self, &addr, 0, nil, &size, &value), "read property \(selector)")
        return value
    }

    func readString(_ selector: AudioObjectPropertySelector) throws -> String {
        var addr = address(selector)
        var size = UInt32(MemoryLayout<CFString>.size)
        var value: Unmanaged<CFString>?
        try check(AudioObjectGetPropertyData(self, &addr, 0, nil, &size, &value), "read string \(selector)")
        guard let value else { throw CoreAudioError(operation: "read string \(selector)", status: -1) }
        return value.takeRetainedValue() as String
    }

    static func defaultOutputDevice() throws -> AudioDeviceID {
        try system.read(kAudioHardwarePropertyDefaultOutputDevice, initial: AudioDeviceID(kAudioObjectUnknown))
    }

    static func defaultInputDevice() throws -> AudioDeviceID {
        try system.read(kAudioHardwarePropertyDefaultInputDevice, initial: AudioDeviceID(kAudioObjectUnknown))
    }

    static func processObject(for pid: pid_t) -> AudioObjectID? {
        var addr = address(kAudioHardwarePropertyTranslatePIDToProcessObject)
        var pid = pid
        var object = AudioObjectID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        let status = AudioObjectGetPropertyData(
            system, &addr, UInt32(MemoryLayout<pid_t>.size), &pid, &size, &object)
        return status == noErr && object != kAudioObjectUnknown ? object : nil
    }
}

/// Converts any device buffer to one format, by default 16 kHz mono Float32. Keeps one converter per input
/// format so the resampler's filter state carries across callbacks.
final class Resampler {
    static let outputFormat = AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 16_000, channels: 1, interleaved: false)!
    let target: AVAudioFormat
    private var converter: AVAudioConverter?

    init(to target: AVAudioFormat = Resampler.outputFormat) {
        self.target = target
    }

    func resample(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        if converter == nil || converter?.inputFormat != buffer.format {
            converter = AVAudioConverter(from: buffer.format, to: target)
            converter?.downmix = true
        }
        guard let converter, buffer.frameLength > 0 else { return nil }
        let ratio = target.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 64
        guard let output = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return nil }
        var supplied = false
        var error: NSError?
        converter.convert(to: output, error: &error) { _, status in
            if supplied {
                status.pointee = .noDataNow
                return nil
            }
            supplied = true
            status.pointee = .haveData
            return buffer
        }
        return error == nil ? output : nil
    }

    func convert(_ buffer: AVAudioPCMBuffer) -> [Float] {
        guard let output = resample(buffer), let channel = output.floatChannelData?[0] else { return [] }
        return Array(UnsafeBufferPointer(start: channel, count: Int(output.frameLength)))
    }
}

/// Microphone through AVAudioEngine. A route change (AirPods, Bluetooth reconnect, sample-rate change) stops
/// the engine, so each start makes a new engine on the current default input.
final class MicSource: CaptureSource {
    private var engine: AVAudioEngine?
    private let resampler = Resampler()
    private var observer: NSObjectProtocol?
    var onDeviceChange: ((String) -> Void)?

    var deviceName: String? { try? AudioObjectID.defaultInputDevice().readString(kAudioObjectPropertyName) }

    func start(_ handler: @escaping ChunkHandler) throws {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            throw CoreAudioError(operation: "open microphone (no input device)", status: -1)
        }
        self.engine = engine
        // Before the engine starts: opening the microphone can change the configuration at once, as AirPods do
        // when they switch to their call profile.
        observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { [weak self] _ in
            self?.onDeviceChange?("the input configuration changed")
        }
        input.installTap(onBus: 0, bufferSize: 4096, format: format) { [resampler] buffer, when in
            handler(resampler.convert(buffer), when.isHostTimeValid ? when.hostTime : mach_absolute_time())
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            stop()
            throw error
        }
    }

    func stop() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        guard let engine else { return }
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        self.engine = nil
    }
}

/// Meeting audio through a Core Audio process tap (macOS 14.2+), read through a private aggregate device
/// clocked by the default output device. The tap is a stereo mix of every process except this one, or of the
/// process objects given to `setProcesses`. The tap and the aggregate are built for one output device at one
/// format, so the source asks for a restart when the default output, its sample rate or the tap format changes.
final class SystemSource: CaptureSource {
    private let ioQueue = DispatchQueue(label: "bircher.system-io", qos: .userInteractive)
    private let resampler = Resampler()
    /// Guards `processes`, `tapDescription` and `tapID`: the scope queue changes the processes while another
    /// queue builds or destroys the tap. The scope queue does not use the IO queue for this, so a change of
    /// the processes never holds up the audio callbacks.
    private let tapLock = NSLock()
    /// Nil taps every process except this one.
    private var processes: [AudioObjectID]?
    private var tapDescription: CATapDescription?
    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    private var procID: AudioDeviceIOProcID?
    private var listeners: [(object: AudioObjectID, selector: AudioObjectPropertySelector, block: AudioObjectPropertyListenerBlock)] = []
    /// Counts the teardowns. Changed on the IO queue only, where the listeners also run.
    private var builds = 0
    var onDeviceChange: ((String) -> Void)?

    var deviceName: String? { try? AudioObjectID.defaultOutputDevice().readString(kAudioObjectPropertyName) }

    func start(_ handler: @escaping ChunkHandler) throws {
        do {
            try build(handler)
        } catch {
            stop()
            throw error
        }
    }

    /// Limits the tap to these process objects. A tap that exists takes the new list while it runs, so the
    /// audio has no gap. If Core Audio refuses the change, the tap is rebuilt, which costs a `gap` event.
    func setProcesses(_ processes: [AudioObjectID]) {
        tapLock.withLock {
            self.processes = processes
            guard tapID != kAudioObjectUnknown, let tapDescription else { return }
            tapDescription.processes = Self.mixdown(processes)
            var addr = address(kAudioTapPropertyDescription)
            // The property data is the object reference, as for a CFString property.
            var reference = Unmanaged.passUnretained(tapDescription)
            let status = AudioObjectSetPropertyData(
                tapID, &addr, 0, nil, UInt32(MemoryLayout<Unmanaged<CATapDescription>>.size), &reference)
            if status == noErr {
                Log.info("system: the tap now holds \(processes.count) processes of the selected apps")
            } else {
                onDeviceChange?("the tap refused its new process list (OSStatus \(status))")
            }
        }
    }

    /// The processes of a mixdown tap. While no selected app has an audio process, the tap holds the sidecar's
    /// own process, which plays nothing: a tap with no process at all is not documented to work, and a refused
    /// tap would leave the track without audio after an app starts.
    private static func mixdown(_ processes: [AudioObjectID]) -> [AudioObjectID] {
        processes.isEmpty ? AudioObjectID.processObject(for: getpid()).map { [$0] } ?? [] : processes
    }

    private func build(_ handler: @escaping ChunkHandler) throws {
        let (description, tap) = try tapLock.withLock { () throws -> (CATapDescription, AudioObjectID) in
            let description = if let processes {
                CATapDescription(stereoMixdownOfProcesses: Self.mixdown(processes))
            } else {
                CATapDescription(
                    stereoGlobalTapButExcludeProcesses: AudioObjectID.processObject(for: getpid()).map { [$0] } ?? [])
            }
            description.uuid = UUID()
            description.name = "Bircher meeting audio"
            description.isPrivate = true
            description.muteBehavior = .unmuted
            try check(AudioHardwareCreateProcessTap(description, &tapID), "create process tap")
            tapDescription = description
            return (description, tapID)
        }

        var streamDescription = try tap.read(kAudioTapPropertyFormat, initial: AudioStreamBasicDescription())
        guard let format = AVAudioFormat(streamDescription: &streamDescription) else {
            throw CoreAudioError(operation: "read tap format", status: -1)
        }

        let outputID = try AudioObjectID.defaultOutputDevice()
        let outputUID = try outputID.readString(kAudioDevicePropertyDeviceUID)
        let outputRate = try? outputID.read(kAudioDevicePropertyNominalSampleRate, initial: Float64(0))
        let aggregate: [String: Any] = [
            kAudioAggregateDeviceNameKey: "Bircher Tap",
            kAudioAggregateDeviceUIDKey: UUID().uuidString,
            kAudioAggregateDeviceMainSubDeviceKey: outputUID,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: outputUID]],
            kAudioAggregateDeviceTapListKey: [
                [kAudioSubTapDriftCompensationKey: true, kAudioSubTapUIDKey: description.uuid.uuidString],
            ],
        ]
        try check(
            AudioHardwareCreateAggregateDevice(aggregate as CFDictionary, &aggregateID), "create aggregate device")

        // The block reads its buffers in `format`. A rebuild after a format change makes a new block.
        try check(
            AudioDeviceCreateIOProcIDWithBlock(&procID, aggregateID, ioQueue) { [resampler] _, input, inputTime, _, _ in
                guard let buffer = AVAudioPCMBuffer(pcmFormat: format, bufferListNoCopy: input, deallocator: nil)
                else { return }
                handler(resampler.convert(buffer), inputTime.pointee.mHostTime)
            }, "create IO proc")
        try check(AudioDeviceStart(aggregateID, procID), "start aggregate device")

        // Core Audio reports one device switch as several property changes. Each listener compares with the
        // values of this build, so a report that changed nothing causes no rebuild. A report that was already
        // on its way when this build was torn down is for a tap that is gone, and is dropped.
        let built = streamDescription
        listen(.system, kAudioHardwarePropertyDefaultOutputDevice, "the default output changed") {
            (try? AudioObjectID.defaultOutputDevice()) != outputID
        }
        listen(outputID, kAudioDevicePropertyNominalSampleRate, "the sample rate of the output device changed") {
            (try? outputID.read(kAudioDevicePropertyNominalSampleRate, initial: Float64(0))) != outputRate
        }
        listen(tap, kAudioTapPropertyFormat, "the tap format changed") {
            guard let current = try? tap.read(kAudioTapPropertyFormat, initial: AudioStreamBasicDescription())
            else { return true }
            return current.mSampleRate != built.mSampleRate
                || current.mChannelsPerFrame != built.mChannelsPerFrame
                || current.mFormatFlags != built.mFormatFlags
                || current.mBitsPerChannel != built.mBitsPerChannel
        }

        let held = tapLock.withLock { processes.map { "\($0.count) processes of the selected apps" } ?? "all processes" }
        Log.info("system: tapping \(held) through \(deviceName ?? "unknown output") at \(format.sampleRate) Hz")
    }

    private func listen(
        _ object: AudioObjectID, _ selector: AudioObjectPropertySelector, _ reason: String,
        changed: @escaping () -> Bool
    ) {
        let build = builds
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            guard let self, self.builds == build, changed() else { return }
            self.onDeviceChange?(reason)
        }
        var addr = address(selector)
        let status = AudioObjectAddPropertyListenerBlock(object, &addr, ioQueue, block)
        guard status == noErr else {
            // The watchdog still restarts a source that stops.
            Log.info("system: cannot listen for property \(selector) (OSStatus \(status))")
            return
        }
        listeners.append((object, selector, block))
    }

    private func teardown() {
        for listener in listeners {
            var addr = address(listener.selector)
            AudioObjectRemovePropertyListenerBlock(listener.object, &addr, ioQueue, listener.block)
        }
        listeners = []
        builds += 1
        if aggregateID != kAudioObjectUnknown {
            AudioDeviceStop(aggregateID, procID)
            if let procID { AudioDeviceDestroyIOProcID(aggregateID, procID) }
            AudioHardwareDestroyAggregateDevice(aggregateID)
        }
        tapLock.withLock {
            if tapID != kAudioObjectUnknown { AudioHardwareDestroyProcessTap(tapID) }
            tapID = AudioObjectID(kAudioObjectUnknown)
            tapDescription = nil
        }
        procID = nil
        aggregateID = AudioObjectID(kAudioObjectUnknown)
    }

    func stop() {
        ioQueue.sync { teardown() }
    }
}

struct ReplayFailure: Error, CustomStringConvertible {
    let description: String
}

/// Streams an audio file as if it were a live device: 100 ms chunks stamped with host times on the session
/// clock, each delivered once the time of its last frame has passed, as a device does. `speed` above 1 delivers
/// faster than real time; the timeline still places every chunk at its true position. `faults` make it act as
/// a device that changes, stalls or dies. Used to test the full streaming path without devices or TCC
/// permissions.
final class ReplaySource: CaptureSource {
    private let url: URL
    private let speed: Double
    private let clock: SessionClock
    private let faults: [ReplayFault]
    private let resampler = Resampler()
    /// Guards `script` and `generation`. A start and the delivery task of the start before it can overlap.
    private let lock = NSLock()
    private var script: ReplayScript?
    private var generation = 0
    private var task: Task<Void, Never>?
    var onDeviceChange: ((String) -> Void)?
    /// Called when the file ends. A device never ends, so nothing must restart the source then.
    var onEnd: (() -> Void)?

    init(url: URL, speed: Double, clock: SessionClock, faults: [ReplayFault] = []) {
        self.url = url
        self.speed = speed
        self.clock = clock
        self.faults = faults
    }

    func start(_ handler: @escaping ChunkHandler) throws {
        let file = try AVAudioFile(forReading: url)
        let (started, position, generation) = lock.withLock {
            var script = self.script ?? ReplayScript(faults: faults, frameRate: file.processingFormat.sampleRate)
            let started = script.start(sessionNow: clock.now)
            self.script = script
            self.generation += 1
            return (started, script.position, self.generation)
        }
        guard started else { throw ReplayFailure(description: "the replay of \(url.lastPathComponent) is dead") }
        file.framePosition = min(AVAudioFramePosition(position), file.length)
        task = Task.detached { await self.deliver(file, generation: generation, to: handler) }
    }

    private func deliver(_ file: AVAudioFile, generation: Int, to handler: ChunkHandler) async {
        let format = file.processingFormat
        let chunkFrames = Int(format.sampleRate / 10)
        var deviceRate: Resampler?
        while !Task.isCancelled {
            let next = lock.withLock { () -> (step: ReplayScript.Step, position: Int, rate: Double?)? in
                guard self.generation == generation, var script = self.script else { return nil }
                let step = script.step()
                self.script = script
                return (step, script.position, script.rate)
            }
            guard let next else { return }
            guard case .deliver(let untilFrame) = next.step else {
                if next.step == .halt(announce: true) { onDeviceChange?("replay fault: the device changed") }
                return
            }
            let frames = AVAudioFrameCount(min(chunkFrames, (untilFrame ?? .max) - next.position))
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames),
                  (try? file.read(into: buffer, frameCount: frames)) != nil,
                  buffer.frameLength > 0
            else {
                let seconds = String(format: "%.1f", Double(next.position) / format.sampleRate)
                Log.info("replay: finished \(url.lastPathComponent) at \(seconds) s")
                onEnd?()
                return
            }
            let start = Double(next.position) / format.sampleRate
            let end = start + Double(buffer.frameLength) / format.sampleRate
            let delay = end / speed - clock.now
            if delay > 0 { try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000)) }
            guard !Task.isCancelled else { return }

            var delivered = buffer
            if let rate = next.rate, rate != format.sampleRate {
                if deviceRate?.target.sampleRate != rate, let target = AVAudioFormat(
                    standardFormatWithSampleRate: rate, channels: format.channelCount) {
                    deviceRate = Resampler(to: target)
                }
                delivered = deviceRate?.resample(buffer) ?? buffer
            }
            handler(resampler.convert(delivered), clock.hostTime(atSeconds: start))
            lock.withLock {
                if self.generation == generation { script?.delivered(frames: Int(buffer.frameLength)) }
            }
        }
    }

    func stop() { task?.cancel() }
}
