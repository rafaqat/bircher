import AVFoundation
import Foundation
import KokoroANE

/// `bircher-voice [-v voice] [--speed x] [--models dir] -o out.wav text...`
///
/// Writes the sentence as a mono WAV that starts at the first spoken sound, so a script that places the
/// clip at t seconds knows the speech starts at t.
@main
struct BircherVoice {
    static func main() async {
        do {
            try await run(Array(CommandLine.arguments.dropFirst()))
        } catch {
            FileHandle.standardError.write(Data("bircher-voice: \(error)\n".utf8))
            exit(1)
        }
    }

    static func run(_ arguments: [String]) async throws {
        var voice = KokoroAneConstants.defaultVoice
        var speed = KokoroAneConstants.defaultSpeed
        var output: URL?
        var models = ProcessInfo.processInfo.environment["BIRCHER_VOICE_MODELS"].map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
                .appending(path: "Bircher/Models/kokoro-ane")
        var words: [String] = []
        var rest = arguments.makeIterator()
        func value(_ flag: String) throws -> String {
            guard let next = rest.next() else { throw Failure("\(flag) needs a value") }
            return next
        }
        while let argument = rest.next() {
            switch argument {
            case "-v", "--voice": voice = try value(argument)
            case "-o", "--output": output = URL(fileURLWithPath: try value(argument))
            case "--models": models = URL(fileURLWithPath: try value(argument))
            case "--speed":
                guard let parsed = Float(try value(argument)), parsed > 0 else { throw Failure("--speed needs a positive number") }
                speed = parsed
            default: words.append(argument)
            }
        }
        guard let output, !words.isEmpty else {
            throw Failure("usage: bircher-voice [-v voice] [--speed x] [--models dir] -o out.wav text...")
        }

        let manager = KokoroAneManager(directory: models, defaultVoice: voice)
        if !manager.assets.isComplete {
            FileHandle.standardError.write(Data("bircher-voice: downloading Kokoro into \(models.path)\n".utf8))
            try await manager.assets.ensureAll()
        }
        try await manager.initialize()
        let result = try await manager.synthesizeDetailed(text: words.joined(separator: " "), voice: voice, speed: speed)
        let leading = Int(KokoroAneWordTiming.leadingSilence(of: result) * Double(result.sampleRate))
        try write(Array(result.samples.dropFirst(leading)), sampleRate: result.sampleRate, to: output)
    }

    static func write(_ samples: [Float], sampleRate: Int, to url: URL) throws {
        let settings: [String: Any] = [
            AVFormatIDKey: kAudioFormatLinearPCM,
            AVSampleRateKey: sampleRate,
            AVNumberOfChannelsKey: 1,
            AVLinearPCMBitDepthKey: 16,
            AVLinearPCMIsFloatKey: false,
            AVLinearPCMIsBigEndianKey: false,
        ]
        let file = try AVAudioFile(forWriting: url, settings: settings, commonFormat: .pcmFormatFloat32, interleaved: false)
        guard let buffer = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(samples.count)) else {
            throw Failure("cannot allocate \(samples.count) frames")
        }
        buffer.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { buffer.floatChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
        try file.write(from: buffer)
    }
}

struct Failure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}
