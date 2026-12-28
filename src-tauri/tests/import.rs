//! Import of audio files (docs/architecture.md, "Import of audio files"): one stopped meeting from each file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;
use serde_json::{json, Value};

/// Keeps the `import:state` events, as the window gets them.
#[derive(Default)]
struct ImportEvents(Mutex<Vec<Value>>);

impl EventSink for ImportEvents {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Import(_) = &event {
            assert_eq!(event.name(), "import:state");
            self.0
                .lock()
                .unwrap()
                .push(serde_json::to_value(&event).unwrap());
        }
    }
}

struct App {
    meetings: Meetings,
    events: Arc<ImportEvents>,
    dir: tempfile::TempDir,
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let events = Arc::new(ImportEvents::default());
    let meetings = Meetings::open(
        dir.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))),
        events.clone(),
    )
    .unwrap();
    App {
        meetings,
        events,
        dir,
    }
}

/// 12 March 2026, 10:00:40 UTC.
const CHANGED_AT_MS: i64 = 1_773_309_640_000;
const SEVEN_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

fn now_ms() -> i64 {
    UNIX_EPOCH.elapsed().unwrap().as_millis() as i64
}

impl App {
    /// A file that the fake sidecar reads as 40 s of audio, last changed at `CHANGED_AT_MS`.
    fn audio_file(&self, name: &str) -> PathBuf {
        self.file(name, b"RIFF and the audio")
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_millis(CHANGED_AT_MS as u64))
            .unwrap();
        path
    }

    fn titles(&self) -> Vec<String> {
        let list = self.meetings.list().unwrap();
        list.into_iter().map(|m| m.title).collect()
    }

    fn audio_folders(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("data/meetings"))
            .unwrap()
            .count()
    }
}

#[test]
fn an_audio_file_becomes_a_stopped_meeting_with_its_transcript_and_its_audio() {
    let app = app();
    let file = app.audio_file("Board call 12 March.wav");
    let before_ms = now_ms();
    let id = app.meetings.import_audio(&file).unwrap();
    let after_ms = now_ms();

    let detail = app.meetings.detail(&id).unwrap();
    let meeting = &detail.meeting;
    assert_eq!(
        (
            meeting.title.as_str(),
            meeting.state,
            meeting.started_at_ms,
            meeting.ended_at_ms,
            meeting.recording_mode
        ),
        (
            "Board call 12 March",
            MeetingState::Stopped,
            // The audio is 40 s long and it ends when the file was last changed.
            Some(CHANGED_AT_MS - 40_000),
            Some(CHANGED_AT_MS),
            Some(RecordingMode::Recoverable)
        )
    );
    // The recording is months old. The 7 days of its audio count from the import, so the sweep leaves it.
    let MeetingAudio::Kept {
        delete_after_ms: Some(delete_after_ms),
    } = meeting.audio
    else {
        panic!("{:?}", meeting.audio)
    };
    assert!(
        (before_ms + SEVEN_DAYS_MS..=after_ms + SEVEN_DAYS_MS).contains(&delete_after_ms),
        "the audio is deleted {} ms after the import",
        delete_after_ms - after_ms
    );
    assert_eq!(app.meetings.sweep_audio(after_ms).unwrap(), []);
    // All the speakers of a file are in the system track.
    let lines: Vec<(Track, &str)> = detail
        .segments
        .iter()
        .map(|s| (s.track, s.text.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (
                Track::System,
                "Thanks for joining. Let's review the launch plan for the notes app."
            ),
            (
                Track::System,
                "Agreed. Priya suggested we move the beta to March fifteenth."
            ),
            (
                Track::System,
                "I can draft it, but we have not decided who owns pricing."
            ),
            (
                Track::System,
                "Okay. One blocker is the audio permission prompt on older Macs."
            ),
        ]
    );
    assert_eq!(
        detail.revision.map(|r| r.source),
        Some(RevisionSource::Batch)
    );

    // The track file is in the folder of the meeting, and the sidecar got a key for it.
    let track =
        std::fs::read_to_string(Path::new(&meeting.audio_dir).join("system.pcm.enc")).unwrap();
    let (source, key) = track.trim_end().split_once('\n').unwrap();
    assert_eq!(source, file.to_str().unwrap());
    let key: Value = serde_json::from_str(key).unwrap();
    assert_eq!(key["cmd"], "key");
    let digits = key["key"].as_str().unwrap();
    assert!(
        digits.len() == 64 && digits.chars().all(|c| c.is_ascii_hexdigit()),
        "{digits}"
    );

    // The meeting is one like each other: its transcript can be built again, and it can be deleted.
    app.meetings.rebuild_transcript(&id).unwrap();
    app.meetings.delete(&id).unwrap();
    assert_eq!((app.titles(), app.audio_folders()), (vec![], 0));
}

#[test]
fn a_file_that_is_not_audio_gives_the_reason_and_leaves_no_meeting() {
    let app = app();
    let failure = app
        .meetings
        .import_audio(&app.file("notes.wav", b"not audio"))
        .unwrap_err();
    assert_eq!(
        (failure.reason.to_string().as_str(), failure.meeting_id),
        (
            "capture: import failed: audio_unreadable: macOS cannot read this file as audio",
            None
        )
    );
    let missing = app
        .meetings
        .import_audio(&app.dir.path().join("no such file.m4a"))
        .unwrap_err();
    assert_eq!(
        (missing.reason.to_string().as_str(), missing.meeting_id),
        ("io: No such file or directory (os error 2)", None)
    );
    assert_eq!((app.titles(), app.audio_folders()), (vec![], 0));
}

#[test]
fn an_import_reports_each_file_and_a_file_that_fails_does_not_stop_the_next() {
    let app = app();
    let files = [
        app.audio_file("first.wav"),
        app.file("second.wav", b"not audio"),
        app.audio_file("third.m4a"),
    ];
    app.meetings.import_audio_files(&files);

    let mut titles = app.titles();
    titles.sort();
    assert_eq!(titles, ["first", "third"]);
    let list = app.meetings.list().unwrap();
    let id = |title: &str| list.iter().find(|m| m.title == title).unwrap().id.0.clone();
    assert_eq!(
        *app.events.0.lock().unwrap(),
        [
            json!({ "file": "first.wav", "position": 1, "of": 3, "state": "running" }),
            json!({ "file": "first.wav", "position": 1, "of": 3, "state": "done", "meetingId": id("first") }),
            json!({ "file": "second.wav", "position": 2, "of": 3, "state": "running" }),
            json!({
                "file": "second.wav", "position": 2, "of": 3, "state": "failed", "meetingId": null,
                "reason": "capture: import failed: audio_unreadable: macOS cannot read this file as audio"
            }),
            json!({ "file": "third.m4a", "position": 3, "of": 3, "state": "running" }),
            json!({ "file": "third.m4a", "position": 3, "of": 3, "state": "done", "meetingId": id("third") }),
        ]
    );
}
