import XCTest
@testable import BircherCaptureCore

/// 10:00 on the day of the tests.
private let ten = Date(timeIntervalSince1970: 1_772_532_000)

private func entry(
    _ title: String, from: Double, to: Double, allDay: Bool = false, cancelled: Bool = false, declined: Bool = false,
    people: [String] = []
) -> CalendarEntry {
    CalendarEntry(
        title: title, start: ten.addingTimeInterval(from * 60), end: ten.addingTimeInterval(to * 60), allDay: allDay,
        cancelled: cancelled, declined: declined, people: people)
}

final class CalendarPickTests: XCTestCase {
    func testTheEventThatRunsNowIsTheEventOfTheMeeting() {
        let entries = [entry("Before", from: -90, to: -30), entry("Now", from: -5, to: 25), entry("Next", from: 30, to: 60)]
        XCTAssertEqual(CalendarPick.event(at: ten, from: entries)?.title, "Now")
        // The end of an event is not in the event.
        XCTAssertEqual(CalendarPick.event(at: ten.addingTimeInterval(25 * 60), from: entries)?.title, "Next")
        XCTAssertEqual(CalendarPick.event(at: ten.addingTimeInterval(-5 * 60), from: entries)?.title, "Now")
    }

    func testAShortEventInsideALongBlockIsTheEvent() {
        let entries = [entry("Focus block", from: -120, to: 120), entry("Stand-up", from: -2, to: 13)]
        XCTAssertEqual(CalendarPick.event(at: ten, from: entries)?.title, "Stand-up")
    }

    func testWithNoEventNowTheFirstEventOfTheNext15MinutesIsTheEvent() {
        let entries = [entry("Later", from: 14, to: 44), entry("Soon", from: 5, to: 35), entry("Too late", from: 16, to: 46)]
        XCTAssertEqual(CalendarPick.event(at: ten, from: entries)?.title, "Soon")
        XCTAssertEqual(CalendarPick.event(at: ten, from: [entries[2]]), nil)
        XCTAssertEqual(CalendarPick.event(at: ten, from: [entry("At the limit", from: 15, to: 45)])?.title, "At the limit")
        // An event that runs now comes before an event that starts soon.
        XCTAssertEqual(
            CalendarPick.event(at: ten, from: entries + [entry("Runs", from: -50, to: 1)])?.title, "Runs")
    }

    func testAnEventForTheDayOrCancelledOrDeclinedOrWithNoTitleIsNeverTheEvent() {
        let entries = [
            entry("Holiday", from: -600, to: 840, allDay: true),
            entry("Cancelled", from: -5, to: 25, cancelled: true),
            entry("Declined", from: -4, to: 26, declined: true),
            entry("  ", from: -3, to: 27),
        ]
        XCTAssertEqual(CalendarPick.event(at: ten, from: entries), nil)
        XCTAssertEqual(CalendarPick.event(at: ten, from: []), nil)
    }

    func testTwoEventsWithTheSameStartGiveTheSameEventEachTime() {
        let a = entry("Review", from: 0, to: 30)
        let b = entry("Design", from: 0, to: 30)
        let c = entry("Zebra", from: 0, to: 20)
        XCTAssertEqual(CalendarPick.event(at: ten, from: [a, b])?.title, "Design")
        XCTAssertEqual(CalendarPick.event(at: ten, from: [b, a])?.title, "Design")
        XCTAssertEqual(CalendarPick.event(at: ten, from: [a, b, c])?.title, "Zebra")
    }

    func testTheEventHasItsTimesInMillisecondsAndEachPersonOnce() throws {
        let people = ["Priya Shah", " Omar ", "", "Priya Shah"] + (1...30).map { "Person \($0)" }
        let event = Events.CalendarEvent(entry(" Launch review ", from: 0, to: 30, people: people))
        XCTAssertEqual(event.title, "Launch review")
        XCTAssertEqual(event.startMs, 1_772_532_000_000)
        XCTAssertEqual(event.endMs, 1_772_533_800_000)
        XCTAssertEqual(event.people.count, 20)
        XCTAssertEqual(Array(event.people.prefix(3)), ["Priya Shah", "Omar", "Person 1"])

        let line = try JSONEncoder().encode(Events.CalendarNow(access: "not_asked", event: nil))
        XCTAssertEqual(String(decoding: line, as: UTF8.self).contains("\"event\""), false)
        let json = try JSONSerialization.jsonObject(with: line) as? [String: String]
        XCTAssertEqual(json, ["type": "calendar", "access": "not_asked"])
    }
}
