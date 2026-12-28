import Foundation

/// stdout events of docs/capture-protocol.md. Each struct encodes to one NDJSON line.
public enum Events {
    public struct Started: Encodable {
        public let type = "started"
        public let startedAtUnixMs: Int64
        public let sampleRate: Int
        public let tracks: [String]
        public let model: String
        public let audioDir: String
        /// The tracks that get `speakers` events.
        public let speakers: [String]
        public init(startedAtUnixMs: Int64, sampleRate: Int, tracks: [String], model: String, audioDir: String, speakers: [String]) {
            self.startedAtUnixMs = startedAtUnixMs
            self.sampleRate = sampleRate
            self.tracks = tracks
            self.model = model
            self.audioDir = audioDir
            self.speakers = speakers
        }
    }

    public struct Model: Encodable {
        public let type = "model"
        public let state: String
        public let progress: Double?
        public let name: String?
        public init(state: String, progress: Double? = nil, name: String? = nil) {
            self.state = state
            self.progress = progress
            self.name = name
        }
    }

    public struct Level: Encodable {
        public let type = "level"
        public let t: Double
        public let levels: [String: Float]
        public init(t: Double, levels: [String: Float]) {
            self.t = rounded(t)
            self.levels = levels.mapValues { ($0 * 1000).rounded() / 1000 }
        }
    }

    public struct Words: Encodable {
        public let type = "words"
        public let track: String
        public let committed: [Word]
        public let provisional: [Word]
        public init(track: String, delta: WordDelta) {
            self.track = track
            self.committed = delta.committed.map(roundedWord)
            self.provisional = delta.provisional.map(roundedWord)
        }
    }

    public struct GapEvent: Encodable {
        public let type = "gap"
        public let track: String
        public let start: Double
        public let end: Double
        public let reason: GapReason
        public init(track: String, gap: Gap) {
            self.track = track
            self.start = rounded(gap.start)
            self.end = rounded(gap.end)
            self.reason = gap.reason
        }
    }

    public struct Speakers: Encodable {
        public let type = "speakers"
        public let track: String
        public let start: Double
        public let end: Double
        public let spans: [SpeakerSpan]
        public init(track: String, window: SpeakerWindow) {
            self.track = track
            self.start = rounded(window.start)
            self.end = rounded(window.end)
            self.spans = window.spans.map {
                SpeakerSpan(speaker: $0.speaker, start: rounded($0.start), end: rounded($0.end))
            }
        }
    }

    public struct DiarizationError: Encodable {
        public let type = "der"
        public let der: Double
        public let missS: Double
        public let falseAlarmS: Double
        public let confusionS: Double
        public let referenceSpeechS: Double
        /// The model's speaker slot for each reference speaker that got one.
        public let speakers: [String: Int]
        public init(der: Double, miss: Double, falseAlarm: Double, confusion: Double, referenceSpeechS: Double, speakers: [String: Int]) {
            self.der = rounded(der)
            self.missS = rounded(miss)
            self.falseAlarmS = rounded(falseAlarm)
            self.confusionS = rounded(confusion)
            self.referenceSpeechS = rounded(referenceSpeechS)
            self.speakers = speakers
        }
    }

    public struct Pause: Encodable {
        public let type = "pause"
        public let t: Double
        public let reason: PauseReason
        public init(t: Double, reason: PauseReason) {
            self.t = rounded(t)
            self.reason = reason
        }
    }

    public struct Resume: Encodable {
        public let type = "resume"
        public let t: Double
        public init(t: Double) {
            self.t = rounded(t)
        }
    }

    public struct Sleep: Encodable {
        public let type = "sleep"
        public let t: Double
        public let sleptS: Double
        public let ended: Bool
        public init(_ sleep: SystemSleep) {
            self.t = rounded(sleep.t)
            self.sleptS = rounded(sleep.sleptS)
            self.ended = sleep.ended
        }
    }

    public struct Warning: Encodable {
        public let type = "warning"
        public let code: String
        public let message: String
        public init(code: String, message: String) {
            self.code = code
            self.message = message
        }
    }

    public struct Failure: Encodable {
        public let type = "error"
        public let code: String
        public let message: String
        public let fatal: Bool
        public init(code: String, message: String, fatal: Bool) {
            self.code = code
            self.message = message
            self.fatal = fatal
        }
    }

    public struct Stopped: Encodable {
        public let type = "stopped"
        public let durationS: Double
        public let files: [String: String]
        public init(durationS: Double, files: [String: String]) {
            self.durationS = rounded(durationS)
            self.files = files
        }
    }

    public struct Scope: Encodable, Equatable, Sendable {
        public let type = "scope"
        public let all: Bool
        public let apps: [ScopeApp]
        public init(all: Bool, apps: [ScopeApp]) {
            self.all = all
            self.apps = apps
        }
    }

    public struct Apps: Encodable, Equatable, Sendable {
        public let type = "apps"
        public let apps: [ListedApp]
    }

    public struct Mic: Encodable, Equatable, Sendable {
        public let type = "mic"
        public let apps: [MicApp]
    }

    public struct Check: Encodable {
        public let type = "check"
        public let mic: String
        public let systemAudio: String
        public let defaultInput: String?
        public let defaultOutput: String?
        public let models: [String: String]
        public init(mic: String, systemAudio: String, defaultInput: String?, defaultOutput: String?, models: [String: String]) {
            self.mic = mic
            self.systemAudio = systemAudio
            self.defaultInput = defaultInput
            self.defaultOutput = defaultOutput
            self.models = models
        }
    }

    static func rounded(_ value: Double) -> Double { (value * 1000).rounded() / 1000 }

    static func roundedWord(_ word: Word) -> Word {
        Word(w: word.w, s: rounded(word.s), e: rounded(word.e), c: (word.c * 100).rounded() / 100)
    }
}

/// Serializes events onto stdout from any thread, one line each.
public final class Emitter: @unchecked Sendable {
    private let queue = DispatchQueue(label: "bircher.emitter")
    private let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return encoder
    }()
    private let write: @Sendable (Data) -> Void

    public init(write: @escaping @Sendable (Data) -> Void = { FileHandle.standardOutput.write($0) }) {
        self.write = write
    }

    public func emit(_ event: some Encodable) {
        guard var line = try? encoder.encode(event) else { return }
        line.append(0x0A)
        queue.sync { write(line) }
    }
}
