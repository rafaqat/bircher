import XCTest
@testable import BircherCaptureCore

final class ReplayFaultTests: XCTestCase {
    func testParsesEachKindPerTrackInTimeOrder() throws {
        let faults = try ReplayFault.parse(
            "system:stall@12.5,mic:change@3+0.5/24000,system:change@4.25+1.5,mic:dead@9",
            replayTracks: ["mic", "system"]
        ).get()
        XCTAssertEqual(faults, [
            "mic": [
                ReplayFault(at: 3, kind: .change(lost: 0.5, rate: 24_000)),
                ReplayFault(at: 9, kind: .dead),
            ],
            "system": [
                ReplayFault(at: 4.25, kind: .change(lost: 1.5, rate: nil)),
                ReplayFault(at: 12.5, kind: .stall),
            ],
        ])
    }

    func testRejectsBadSpecs() {
        let bad = [
            "", "mic", "mic:", "mic:change", "mic:change@3", "mic:change@+1", "mic:change@3+", "mic:stall@",
            "mic:stall@x", "mic:stall@-1", "mic:stall@nan", "mic:stall@inf", "mic:stall@1e3", "mic:stall@+1",
            "mic:stall@1.", "mic:stall@.5", "mic:stall@1.2.3", "mic:pause@1", "mic:stall@1,", ",mic:stall@1",
            "mic:stall@1+2", "mic:dead@1/24000", "mic:change@3+1/", "mic:change@3+1/x",
            // A track without a replay file, or no track.
            "system:stall@1", "speaker:stall@1", ":stall@1",
            // The source cannot lose no audio, and the rate is a whole number of hertz from 8000 to 192000.
            "mic:change@3+0", "mic:change@3+1/7999", "mic:change@3+1/192001", "mic:change@3+1/24000.5", "mic:change@3+1/+24000",
            // Two faults of a track at one time, a fault inside the lost audio of a change, a fault after dead.
            "mic:stall@3,mic:dead@3", "mic:change@3+2,mic:stall@4.9", "mic:dead@3,mic:stall@5",
        ]
        for spec in bad {
            guard case .failure = ReplayFault.parse(spec, replayTracks: ["mic"]) else {
                XCTFail("accepted '\(spec)'")
                continue
            }
        }
    }

    func testAcceptsTheNeighborsOfTheRejectedSpecs() throws {
        let good: [(String, [ReplayFault])] = [
            ("mic:stall@0", [ReplayFault(at: 0, kind: .stall)]),
            ("mic:change@3+0.001/8000", [ReplayFault(at: 3, kind: .change(lost: 0.001, rate: 8000))]),
            ("mic:change@3+1/192000", [ReplayFault(at: 3, kind: .change(lost: 1, rate: 192_000))]),
            ("mic:change@3+2,mic:stall@5", [ReplayFault(at: 3, kind: .change(lost: 2, rate: nil)), ReplayFault(at: 5, kind: .stall)]),
            ("mic:dead@5,mic:stall@3", [ReplayFault(at: 3, kind: .stall), ReplayFault(at: 5, kind: .dead)]),
        ]
        for (spec, expected) in good {
            XCTAssertEqual(try ReplayFault.parse(spec, replayTracks: ["mic"]).get(), ["mic": expected], spec)
        }
    }
}
