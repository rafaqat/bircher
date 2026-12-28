import EventKit
import Foundation
import BircherCaptureCore

/// `bircher-capture calendar [--ask on]`: the calendar event of a meeting that starts now. With `--ask on`,
/// macOS asks the user for the access to the calendar when it did not ask before. Without it, this command
/// never shows a prompt. The command reads the calendar and changes nothing in it.
func calendarNow(_ args: Arguments, emitter: Emitter) async -> Int32 {
    let store = EKEventStore()
    var status = EKEventStore.authorizationStatus(for: .event)
    if status == .notDetermined, args["ask"] == "on" {
        do {
            _ = try await store.requestFullAccessToEvents()
        } catch {
            Log.info("calendar: the request for access failed: \(error)")
        }
        status = EKEventStore.authorizationStatus(for: .event)
    }
    let access: String
    switch status {
    case .fullAccess: access = "granted"
    case .notDetermined: access = "not_asked"
    // Access to write only is no access to read.
    default: access = "denied"
    }
    guard access == "granted" else {
        emitter.emit(Events.CalendarNow(access: access, event: nil))
        return 0
    }
    let now = Date()
    // An event that runs now started before now. One day back holds each event that is not for the whole day.
    let predicate = store.predicateForEvents(
        withStart: now.addingTimeInterval(-24 * 3600), end: now.addingTimeInterval(CalendarPick.lead + 60),
        calendars: nil)
    let entries = store.events(matching: predicate).map { event in
        let attendees = event.attendees ?? []
        return CalendarEntry(
            title: event.title ?? "", start: event.startDate, end: event.endDate, allDay: event.isAllDay,
            cancelled: event.status == .canceled,
            declined: attendees.contains { $0.isCurrentUser && $0.participantStatus == .declined },
            // A room or a device is not a person of the meeting.
            people: attendees
                .filter { !$0.isCurrentUser && ($0.participantType == .person || $0.participantType == .unknown) }
                .compactMap(\.name))
    }
    let event = CalendarPick.event(at: now, from: entries).map(Events.CalendarEvent.init)
    emitter.emit(Events.CalendarNow(access: access, event: event))
    return 0
}
