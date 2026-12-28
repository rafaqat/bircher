import Foundation

/// A stdin command of `record` after the key command (docs/capture-protocol.md).
public enum CaptureCommand: Equatable, Sendable {
    case stop
    case pause(PauseReason)
    case resume

    /// Nil for any other line, a pause with an unknown reason included.
    public init?(line: String) {
        struct Wire: Decodable {
            let cmd: String
            let reason: String?
        }
        guard let wire = try? JSONDecoder().decode(Wire.self, from: Data(line.utf8)) else { return nil }
        switch wire.cmd {
        case "stop": self = .stop
        case "resume": self = .resume
        case "pause":
            guard let reason = wire.reason.flatMap(PauseReason.init(rawValue:)) else { return nil }
            self = .pause(reason)
        default: return nil
        }
    }
}
