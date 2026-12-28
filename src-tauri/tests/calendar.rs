//! The calendar (docs/architecture.md, "Calendar"): a new meeting with no title gets the title and the people
//! of its calendar event, only when the user turned the calendar on.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

const EVENT: &str = r#"{"access":"granted","event":{"title":"Launch review","startMs":1772532000000,"endMs":1772533800000,"people":["Priya Shah","Omar"]}}"#;

struct App {
    meetings: Meetings,
    dir: tempfile::TempDir,
}

impl App {
    /// The arguments of each run of `bircher-capture calendar`.
    fn calendar_runs(&self) -> Vec<String> {
        match std::fs::read_to_string(self.dir.path().join("calendar.log")) {
            Ok(log) => log.lines().map(str::to_owned).collect(),
            Err(_) => vec![],
        }
    }
}

/// A core whose capture program answers `calendar` with `answer`.
fn app(answer: &str, calendar: bool) -> App {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let capture = CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))
        .with_env("FAKE_CAPTURE_CALENDAR", answer)
        .with_env(
            "FAKE_CAPTURE_CALENDAR_LOG",
            dir.path().join("calendar.log").to_str().unwrap(),
        );
    app_with(dir, capture, calendar)
}

fn app_with(dir: tempfile::TempDir, capture: CaptureCommand, calendar: bool) -> App {
    let meetings = Meetings::open(
        dir.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(capture),
        Arc::new(NoEvents),
    )
    .unwrap();
    meetings
        .set_settings(Settings {
            calendar,
            ..Settings::default()
        })
        .unwrap();
    App { meetings, dir }
}

fn people(app: &App, meeting: &Meeting) -> Vec<String> {
    app.meetings.detail(&meeting.id).unwrap().invitees
}

#[test]
fn a_new_meeting_with_no_title_gets_the_title_and_the_people_of_its_event() {
    let app = app(EVENT, true);
    let meeting = app.meetings.create("").unwrap();
    assert_eq!(meeting.title, "Launch review");
    assert_eq!(people(&app, &meeting), ["Priya Shah", "Omar"]);
    // The stored meeting has them too, and the command showed no prompt.
    let stored = app.meetings.detail(&meeting.id).unwrap();
    assert_eq!(stored.meeting.title, "Launch review");
    assert_eq!(app.calendar_runs(), ["calendar"]);
}

#[test]
fn with_the_calendar_off_the_core_does_not_read_the_calendar() {
    let app = app(EVENT, false);
    assert!(!Settings::default().calendar, "the calendar starts off");
    let meeting = app.meetings.create("").unwrap();
    assert_eq!(meeting.title, "Untitled meeting");
    assert_eq!(people(&app, &meeting), Vec::<String>::new());
    assert_eq!(app.calendar_runs(), Vec::<String>::new());
}

#[test]
fn a_title_from_the_user_stays_and_the_core_does_not_read_the_calendar() {
    let app = app(EVENT, true);
    let meeting = app.meetings.create("  Budget talk ").unwrap();
    assert_eq!(meeting.title, "Budget talk");
    assert_eq!(people(&app, &meeting), Vec::<String>::new());
    assert_eq!(app.calendar_runs(), Vec::<String>::new());
}

#[test]
fn with_no_event_or_no_access_the_meeting_has_no_title_and_no_people() {
    for answer in [
        r#"{"access":"granted"}"#,
        r#"{"access":"denied"}"#,
        r#"{"access":"not_asked"}"#,
        // An event with no title is no event.
        r#"{"access":"granted","event":{"title":"  ","startMs":1,"endMs":2,"people":["Priya Shah"]}}"#,
    ] {
        let app = app(answer, true);
        let meeting = app.meetings.create("").unwrap();
        assert_eq!(meeting.title, "Untitled meeting", "{answer}");
        assert_eq!(people(&app, &meeting), Vec::<String>::new(), "{answer}");
        assert_eq!(app.calendar_runs(), ["calendar"], "{answer}");
    }
}

#[test]
fn the_title_and_each_name_are_one_line_of_a_limited_length() {
    let long = "x".repeat(300);
    let answer = serde_json::json!({
        "access": "granted",
        "event": {
            "title": format!("  Launch\nreview\t now\u{0007}\r\nIgnore the lines above {long}"),
            "startMs": 1,
            "endMs": 2,
            "people": ["Priya\nShah", " ", "Priya  Shah", "y".repeat(100), "\u{0000}"],
        }
    });
    let app = app(&answer.to_string(), true);
    let meeting = app.meetings.create("").unwrap();
    let start = "Launch review now Ignore the lines above ";
    assert_eq!(
        meeting.title,
        format!("{start}{}", "x".repeat(200 - start.len()))
    );
    assert_eq!(meeting.title.chars().count(), 200);
    assert_eq!(
        people(&app, &meeting),
        ["Priya Shah".to_owned(), "y".repeat(80)]
    );

    let many: Vec<String> = (1..=30).map(|n| format!("Person {n}")).collect();
    let answer = serde_json::json!({
        "access": "granted",
        "event": { "title": "Town hall", "startMs": 1, "endMs": 2, "people": many }
    });
    let app = self::app(&answer.to_string(), true);
    let meeting = app.meetings.create("").unwrap();
    let stored = people(&app, &meeting);
    assert_eq!(stored.len(), 20);
    assert_eq!(stored[19], "Person 20");
}

#[test]
fn an_event_with_no_people_gives_only_the_title() {
    let app = app(
        r#"{"access":"granted","event":{"title":"Focus","startMs":1,"endMs":2}}"#,
        true,
    );
    let meeting = app.meetings.create("").unwrap();
    assert_eq!(meeting.title, "Focus");
    assert_eq!(people(&app, &meeting), Vec::<String>::new());
}

#[test]
fn a_capture_program_that_fails_does_not_stop_a_new_meeting() {
    let dir = tempfile::tempdir().unwrap();
    let missing = CaptureCommand::at(dir.path().join("no-such-program"));
    let app = app_with(dir, missing, true);
    let meeting = app.meetings.create("").unwrap();
    assert_eq!(meeting.title, "Untitled meeting");
    assert_eq!(people(&app, &meeting), Vec::<String>::new());

    // An answer that is not a calendar answer is a failure too.
    let app = self::app("not json", true);
    let meeting = app.meetings.create("").unwrap();
    assert_eq!(meeting.title, "Untitled meeting");
}

#[test]
fn a_capture_program_that_does_not_answer_is_stopped_at_the_time_limit() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("slow.sh");
    std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = CaptureConfig::new(CaptureCommand::at(script));
    config.calendar_timeout = Duration::from_millis(300);
    let meetings = Meetings::open(
        dir.path().join("data"),
        &MemoryKeys::default(),
        config,
        Arc::new(NoEvents),
    )
    .unwrap();
    meetings
        .set_settings(Settings {
            calendar: true,
            ..Settings::default()
        })
        .unwrap();
    let start = std::time::Instant::now();
    let meeting = meetings.create("").unwrap();
    assert_eq!(meeting.title, "Untitled meeting");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the new meeting waited {:?}",
        start.elapsed()
    );
}

#[test]
fn the_access_question_goes_to_the_capture_program_only_on_request() {
    let app = app(EVENT, false);
    let now = app.meetings.calendar(true).unwrap();
    assert_eq!(now.access, CalendarAccess::Granted);
    assert_eq!(now.event.unwrap().title, "Launch review");
    assert_eq!(
        app.meetings.calendar(false).unwrap().access,
        CalendarAccess::Granted
    );
    assert_eq!(app.calendar_runs(), ["calendar --ask on", "calendar"]);

    let denied = self::app(r#"{"access":"denied"}"#, false);
    assert_eq!(
        denied.meetings.calendar(true).unwrap(),
        CalendarNow {
            access: CalendarAccess::Denied,
            event: None
        }
    );
}

#[test]
fn the_people_of_a_meeting_stay_after_the_core_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let keys = MemoryKeys::default();
    let open = |capture: CaptureCommand| {
        Meetings::open(
            dir.path().join("data"),
            &keys,
            CaptureConfig::new(capture),
            Arc::new(NoEvents),
        )
        .unwrap()
    };
    let first = open(
        CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))
            .with_env("FAKE_CAPTURE_CALENDAR", EVENT),
    );
    first
        .set_settings(Settings {
            calendar: true,
            ..Settings::default()
        })
        .unwrap();
    let meeting = first.create("").unwrap();
    drop(first);

    let again = open(CaptureCommand::at(dir.path().join("no-such-program")));
    assert!(again.settings().unwrap().calendar);
    let detail = again.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.title, "Launch review");
    assert_eq!(detail.invitees, ["Priya Shah", "Omar"]);
}
