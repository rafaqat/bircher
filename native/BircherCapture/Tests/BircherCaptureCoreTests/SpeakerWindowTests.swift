import XCTest
@testable import BircherCaptureCore

final class SpeakerWindowTests: XCTestCase {
    func testEachRunOfActiveFramesIsOneSpanOnTheTrackTimeline() {
        // Two speakers, five frames of 0.1 s that start at frame 20. Speaker 0: frames 0-1 and 4. Speaker 1: 1-3.
        let window = SpeakerWindow(
            probabilities: [
                0.9, 0.1,
                0.8, 0.7,
                0.2, 0.9,
                0.1, 0.6,
                0.5, 0.4,
            ],
            speakers: 2, startFrame: 20, frameSeconds: 0.1)

        XCTAssertEqual(window.start, 2.0, accuracy: 1e-9)
        XCTAssertEqual(window.end, 2.5, accuracy: 1e-9)
        XCTAssertEqual(window.spans.map(\.speaker), [0, 1, 0])
        XCTAssertEqual(window.spans.map(\.start), [2.0, 2.1, 2.4], accuracy: 1e-9)
        XCTAssertEqual(window.spans.map(\.end), [2.2, 2.4, 2.5], accuracy: 1e-9)
    }

    func testAWindowWithNoSpeechHasItsTimesAndNoSpans() {
        let window = SpeakerWindow(probabilities: [0.1, 0.2, 0.3, 0.4], speakers: 2, startFrame: 0, frameSeconds: 0.1)

        XCTAssertEqual(window.start, 0)
        XCTAssertEqual(window.end, 0.2, accuracy: 1e-9)
        XCTAssertEqual(window.spans, [])
    }

    func testTheEventRoundsTimesToMilliseconds() throws {
        let window = SpeakerWindow(probabilities: [0.9, 0.9, 0.9], speakers: 1, startFrame: 1, frameSeconds: 0.1)
        let line = try JSONEncoder().encode(Events.Speakers(track: "system", window: window))
        let event = try XCTUnwrap(JSONSerialization.jsonObject(with: line) as? [String: Any])

        XCTAssertEqual(event["type"] as? String, "speakers")
        XCTAssertEqual(event["track"] as? String, "system")
        XCTAssertEqual(event["start"] as? Double, 0.1)
        XCTAssertEqual(event["end"] as? Double, 0.4)
        let spans = try XCTUnwrap(event["spans"] as? [[String: Any]])
        XCTAssertEqual(spans.count, 1)
        XCTAssertEqual(spans[0]["speaker"] as? Int, 0)
        XCTAssertEqual(spans[0]["start"] as? Double, 0.1)
        XCTAssertEqual(spans[0]["end"] as? Double, 0.4)
    }
}

private func XCTAssertEqual(_ a: [Double], _ b: [Double], accuracy: Double, file: StaticString = #filePath, line: UInt = #line) {
    XCTAssertEqual(a.count, b.count, file: file, line: line)
    for (x, y) in zip(a, b) { XCTAssertEqual(x, y, accuracy: accuracy, file: file, line: line) }
}
