//! The call prompt (docs/architecture.md, "Call prompt"): while the user has it on, the core follows which
//! apps use a microphone, and tells the window. While it is off, the core does not start the watch.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;

/// The names of the apps of each `mic:apps` event.
#[derive(Default)]
struct MicEvents(Mutex<Vec<Vec<String>>>);

impl EventSink for MicEvents {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Mic(payload) = event {
            let names = payload.apps.into_iter().map(|app| app.name).collect();
            self.0.lock().unwrap().push(names);
        }
    }
}

impl MicEvents {
    fn lists(&self) -> Vec<Vec<String>> {
        self.0.lock().unwrap().clone()
    }
}

const ZOOM_STARTS_AND_ENDS: &str = r#"[[],[{"bundleId":"us.zoom.xos","name":"zoom.us"}],[]]"#;

struct App {
    meetings: Meetings,
    events: Arc<MicEvents>,
    dir: tempfile::TempDir,
}

impl App {
    /// "start" and "end" for each run of `bircher-capture mic`.
    fn mic_runs(&self) -> Vec<String> {
        match std::fs::read_to_string(self.dir.path().join("mic.log")) {
            Ok(log) => log.lines().map(str::to_owned).collect(),
            Err(_) => vec![],
        }
    }

    fn set_call_prompt(&self, on: bool) {
        self.meetings
            .set_settings(Settings {
                call_prompt: on,
                ..Settings::default()
            })
            .unwrap();
    }
}

fn capture(dir: &Path, lists: &str) -> CaptureCommand {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))
        .with_env("FAKE_CAPTURE_MIC", lists)
        .with_env(
            "FAKE_CAPTURE_MIC_LOG",
            dir.join("mic.log").to_str().unwrap(),
        )
}

fn open(
    dir: &Path,
    keys: &MemoryKeys,
    capture: CaptureCommand,
    events: Arc<MicEvents>,
) -> Meetings {
    Meetings::open(dir.join("data"), keys, CaptureConfig::new(capture), events).unwrap()
}

fn app(lists: &str) -> App {
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(MicEvents::default());
    let meetings = open(
        dir.path(),
        &MemoryKeys::default(),
        capture(dir.path(), lists),
        events.clone(),
    );
    App {
        meetings,
        events,
        dir,
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_core_does_not_look_at_the_microphone_use_until_the_user_turns_the_prompt_on() {
    let app = app(ZOOM_STARTS_AND_ENDS);
    assert!(!app.meetings.settings().unwrap().call_prompt);
    // A change of another setting does not start the watch.
    app.meetings
        .set_settings(Settings {
            auto_enhance: false,
            ..Settings::default()
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(app.mic_runs(), Vec::<String>::new());
    assert_eq!(app.events.lists(), Vec::<Vec<String>>::new());
    assert_eq!(app.meetings.mic_apps(), []);
}

#[test]
fn with_the_prompt_on_the_window_gets_each_change_of_the_apps_that_use_a_microphone() {
    let app = app(ZOOM_STARTS_AND_ENDS);
    app.set_call_prompt(true);
    wait_until("the three lists", || app.events.lists().len() == 3);
    assert_eq!(
        app.events.lists(),
        [vec![], vec!["zoom.us".to_string()], vec![]]
    );
    // A second "on" starts no second watch.
    app.set_call_prompt(true);
    assert_eq!(app.mic_runs(), ["start"]);
}

#[test]
fn the_list_of_the_core_is_the_last_list_of_the_watch() {
    let app = app(r#"[[{"bundleId":"us.zoom.xos","name":"zoom.us"}]]"#);
    app.set_call_prompt(true);
    wait_until("the list", || !app.meetings.mic_apps().is_empty());
    assert_eq!(
        app.meetings.mic_apps(),
        [AppRef {
            bundle_id: BundleId::parse("us.zoom.xos").unwrap(),
            name: "zoom.us".into()
        }]
    );
}

#[test]
fn turning_the_prompt_off_ends_the_watch_and_clears_the_list() {
    let app = app(r#"[[{"bundleId":"us.zoom.xos","name":"zoom.us"}]]"#);
    app.set_call_prompt(true);
    wait_until("the list", || !app.meetings.mic_apps().is_empty());

    app.set_call_prompt(false);
    // `set_settings` returns after the watch ended and reported its last, empty list.
    assert_eq!(app.meetings.mic_apps(), []);
    assert_eq!(app.events.lists(), [vec!["zoom.us".to_string()], vec![]]);
    assert!(!app.meetings.settings().unwrap().call_prompt);

    // The watch starts again with the next "on".
    app.set_call_prompt(true);
    wait_until("the second watch", || app.events.lists().len() == 3);
    assert_eq!(app.mic_runs().iter().filter(|l| *l == "start").count(), 2);
}

#[test]
fn the_watch_starts_with_the_app_when_the_prompt_was_on() {
    let dir = tempfile::tempdir().unwrap();
    let lists = r#"[[{"bundleId":"us.zoom.xos","name":"zoom.us"}]]"#;
    let keys = MemoryKeys::default();
    {
        let first = open(
            dir.path(),
            &keys,
            capture(dir.path(), lists),
            Arc::default(),
        );
        first
            .set_settings(Settings {
                call_prompt: true,
                ..Settings::default()
            })
            .unwrap();
    }
    let events = Arc::new(MicEvents::default());
    let second = open(
        dir.path(),
        &keys,
        capture(dir.path(), lists),
        events.clone(),
    );
    wait_until("the list of the second run", || {
        !second.mic_apps().is_empty()
    });
    assert_eq!(events.lists(), [vec!["zoom.us".to_string()]]);
}

#[test]
fn a_watch_that_cannot_start_leaves_the_prompt_off() {
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(MicEvents::default());
    let missing = CaptureCommand::at(dir.path().join("no-such-program"));
    let meetings = open(dir.path(), &MemoryKeys::default(), missing, events);
    let error = meetings
        .set_settings(Settings {
            call_prompt: true,
            ..Settings::default()
        })
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("capture: cannot start the capture sidecar"),
        "{error}"
    );
    assert!(!meetings.settings().unwrap().call_prompt);
}
