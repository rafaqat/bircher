import Foundation

/// One simulated device change on a replay track (`--replay-fault`, docs/capture-protocol.md).
public struct ReplayFault: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        /// The source acts as a new device: it drops `lost` seconds, restarts, and delivers at `rate` Hz if given.
        case change(lost: Double, rate: Double?)
        /// The source stops delivering until something restarts it.
        case stall
        /// The source stops delivering, and every restart fails.
        case dead
    }

    /// Seconds of the replay file.
    public let at: Double
    public let kind: Kind

    public init(at: Double, kind: Kind) {
        self.at = at
        self.kind = kind
    }

    public struct Invalid: Error, Equatable, CustomStringConvertible {
        public let description: String
    }

    /// The faults of each track in time order. `replayTracks` are the tracks that have a replay file.
    public static func parse(_ list: String, replayTracks: Set<String>) -> Result<[String: [ReplayFault]], Invalid> {
        var faults: [String: [ReplayFault]] = [:]
        for spec in list.split(separator: ",", omittingEmptySubsequences: false) {
            guard let colon = spec.firstIndex(of: ":"), let fault = ReplayFault(spec[spec.index(after: colon)...]) else {
                return .failure(Invalid(description: "'\(spec)' is not <track>:change@<t>+<lost>[/<rate>], <track>:stall@<t> or <track>:dead@<t>, with a lost time above 0 and a rate of 8000 to 192000 Hz"))
            }
            let track = String(spec[..<colon])
            guard replayTracks.contains(track) else {
                return .failure(Invalid(description: "'\(spec)' names a track without a replay file"))
            }
            faults[track, default: []].append(fault)
        }
        for (track, unsorted) in faults {
            let sorted = unsorted.sorted { $0.at < $1.at }
            for (earlier, later) in zip(sorted, sorted.dropFirst()) where later.at < earlier.end {
                return .failure(Invalid(description: "the \(track) fault at \(later.at) s comes before the fault at \(earlier.at) s has ended"))
            }
            faults[track] = sorted
        }
        return .success(faults)
    }

    /// The first file time at which the next fault of the track can start. No fault follows a dead source.
    private var end: Double {
        switch kind {
        case .change(let lost, _): at + lost
        case .stall: at.nextUp
        case .dead: .infinity
        }
    }

    private init?(_ spec: Substring) {
        let parts = spec.split(separator: "@", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        switch parts[0] {
        case "stall", "dead":
            guard let at = Self.seconds(parts[1]) else { return nil }
            self.init(at: at, kind: parts[0] == "stall" ? .stall : .dead)
        case "change":
            let times = parts[1].split(separator: "+", maxSplits: 1, omittingEmptySubsequences: false)
            guard times.count == 2, let at = Self.seconds(times[0]) else { return nil }
            let lostAndRate = times[1].split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false)
            guard let lost = Self.seconds(lostAndRate[0]), lost > 0 else { return nil }
            var rate: Double?
            if lostAndRate.count == 2 {
                guard lostAndRate[1].allSatisfy(\.isASCIIDigit), let hertz = Int(lostAndRate[1]), (8000...192_000).contains(hertz) else {
                    return nil
                }
                rate = Double(hertz)
            }
            self.init(at: at, kind: .change(lost: lost, rate: rate))
        default:
            return nil
        }
    }

    /// Digits with an optional fraction. `Double.init` alone also takes `nan`, `inf`, a sign and an exponent.
    private static func seconds(_ text: Substring) -> Double? {
        let parts = text.split(separator: ".", omittingEmptySubsequences: false)
        guard (1...2).contains(parts.count), parts.allSatisfy({ !$0.isEmpty && $0.allSatisfy(\.isASCIIDigit) }) else {
            return nil
        }
        return Double(text)
    }
}

private extension Character {
    var isASCIIDigit: Bool { isASCII && isNumber }
}
