import Foundation

/// One event of a calendar, with what the choice of an event needs.
public struct CalendarEntry: Equatable, Sendable {
    public let title: String
    public let start: Date
    public let end: Date
    public let allDay: Bool
    public let cancelled: Bool
    /// The user said no to the event.
    public let declined: Bool
    /// The names of the other people, in the order of the calendar.
    public let people: [String]

    public init(
        title: String, start: Date, end: Date, allDay: Bool = false, cancelled: Bool = false, declined: Bool = false,
        people: [String] = []
    ) {
        self.title = title
        self.start = start
        self.end = end
        self.allDay = allDay
        self.cancelled = cancelled
        self.declined = declined
        self.people = people
    }
}

public enum CalendarPick {
    /// A meeting can start this long before its event.
    public static let lead: TimeInterval = 15 * 60
    /// An event names this many people at most.
    public static let maxPeople = 20

    /// The event of a meeting that starts at `now`. It is the event that runs now. With more than one, it is
    /// the one that started last: a short meeting inside a long block. With none, it is the first event that
    /// starts in the next `lead` seconds. An event for the whole day, a cancelled event, an event that the user
    /// declined and an event with no title are never the event of a meeting.
    public static func event(at now: Date, from entries: [CalendarEntry]) -> CalendarEntry? {
        let usable = entries.filter {
            !$0.allDay && !$0.cancelled && !$0.declined
                && !$0.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        let order: (CalendarEntry, CalendarEntry) -> Bool = { a, b in (a.end, a.title) < (b.end, b.title) }
        let running = usable.filter { $0.start <= now && now < $0.end }
        if let latest = running.map(\.start).max() {
            return running.filter { $0.start == latest }.min(by: order)
        }
        let soon = usable.filter { now < $0.start && $0.start <= now.addingTimeInterval(lead) }
        guard let first = soon.map(\.start).min() else { return nil }
        return soon.filter { $0.start == first }.min(by: order)
    }
}

extension Events {
    /// The answer of `bircher-capture calendar`. `access` is `granted`, `denied` or `not_asked`.
    public struct CalendarNow: Encodable, Equatable, Sendable {
        public let type = "calendar"
        public let access: String
        public let event: CalendarEvent?
        public init(access: String, event: CalendarEvent?) {
            self.access = access
            self.event = event
        }
    }

    public struct CalendarEvent: Encodable, Equatable, Sendable {
        public let title: String
        public let startMs: Int64
        public let endMs: Int64
        public let people: [String]

        public init(_ entry: CalendarEntry) {
            title = entry.title.trimmingCharacters(in: .whitespacesAndNewlines)
            startMs = Int64((entry.start.timeIntervalSince1970 * 1000).rounded())
            endMs = Int64((entry.end.timeIntervalSince1970 * 1000).rounded())
            var seen = Set<String>()
            people = entry.people
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty && seen.insert($0).inserted }
                .prefix(CalendarPick.maxPeople)
                .map { $0 }
        }
    }
}
