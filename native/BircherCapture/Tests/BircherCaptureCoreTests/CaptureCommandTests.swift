import XCTest
@testable import BircherCaptureCore

final class CaptureCommandTests: XCTestCase {
    func testTheRecordingCommands() {
        XCTAssertEqual(CaptureCommand(line: #"{"cmd":"stop"}"#), .stop)
        XCTAssertEqual(CaptureCommand(line: #"{"cmd":"pause","reason":"paused"}"#), .pause(.paused))
        XCTAssertEqual(CaptureCommand(line: #"{"cmd":"pause","reason":"private"}"#), .pause(.private))
        XCTAssertEqual(CaptureCommand(line: #"{"cmd":"resume"}"#), .resume)
    }

    func testOtherLinesAreNoCommand() {
        let lines = [
            #"{"cmd":"pause","reason":"lunch"}"#,
            #"{"cmd":"pause"}"#,
            #"{"cmd":"key","key":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"}"#,
            #"{"cmd":"stop""#,
            "stop",
            "",
        ]
        for line in lines {
            XCTAssertNil(CaptureCommand(line: line), line)
        }
    }
}
