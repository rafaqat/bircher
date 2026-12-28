//! Drives the real capture supervisor against sidecar processes and asserts on what the store keeps.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::error::Error;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::{DataKey, KeyStore, MemoryKeys};
use bircher_lib::meetings::Meetings;
use bircher_lib::protocol::{parse_line, SidecarEvent};
use bircher_lib::store::{DatabaseFile, Store};

#[derive(Default)]
struct Collect(Mutex<Vec<CoreEvent>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        self.0.lock().unwrap().push(event);
    }
}

impl Collect {
    /// The state and the pause of each `capture:state` event.
    fn state_events(&self) -> Vec<(MeetingState, Option<Pause>)> {
        let events = self.0.lock().unwrap();
        events
            .iter()
            .filter_map(|e| {
                if let CoreEvent::State(p) = e {
                    Some((p.state, p.pause))
                } else {
                    None
                }
            })
            .collect()
    }

    fn states(&self) -> Vec<MeetingState> {
        let events = self.0.lock().unwrap();
        events
            .iter()
            .filter_map(|e| {
                if let CoreEvent::State(p) = e {
                    Some(p.state)
                } else {
                    None
                }
            })
            .collect()
    }
}

fn fake_capture() -> CaptureCommand {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    CaptureCommand::at(repo.join("scripts/fake-capture.mjs")).with_env("FAKE_CAPTURE_SPEED", "20")
}

fn script(dir: &Path, name: &str, body: &str) -> CaptureCommand {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    CaptureCommand::at(path)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn texts(segments: &[Segment]) -> Vec<(Track, &str, f64, f64, bool)> {
    segments
        .iter()
        .map(|s| (s.track, s.text.as_str(), s.start_s, s.end_s, s.closed))
        .collect()
}

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

const STARTED: &str = r#"echo '{"type":"started","startedAtUnixMs":1764190000000,"sampleRate":16000,"tracks":["mic","system"],"model":"parakeet-ultra","audioDir":"x"}'"#;

/// Test policy: the latest segment that starts at or before the keystroke.
fn latest_started(typed_at_s: f64, segments: &[Segment]) -> Vec<SegmentId> {
    segments
        .iter()
        .filter(|s| s.start_s <= typed_at_s)
        .max_by(|a, b| a.start_s.total_cmp(&b.start_s))
        .map(|s| s.id.clone())
        .into_iter()
        .collect()
}

const FIXTURE_SEGMENTS: [(Track, &str, f64, f64, bool); 7] = [
    (
        Track::System,
        "Thanks for joining. Let's review the launch plan for the notes app.",
        1.0,
        5.28,
        true,
    ),
    (
        Track::Mic,
        "Sure. I think we should ship the capture work first.",
        6.2,
        9.63,
        true,
    ),
    (
        Track::System,
        "Agreed. Priya suggested we move the beta to March fifteenth.",
        11.0,
        14.71,
        true,
    ),
    (
        Track::Mic,
        "Can someone send the revised proposal by Friday?",
        16.5,
        19.45,
        true,
    ),
    (
        Track::System,
        "I can draft it, but we have not decided who owns pricing.",
        21.0,
        24.93,
        true,
    ),
    (
        Track::Mic,
        "Let's leave pricing open and revisit it next week.",
        27.0,
        30.19,
        true,
    ),
    (
        Track::System,
        "Okay. One blocker is the audio permission prompt on older Macs.",
        32.0,
        35.98,
        true,
    ),
];

#[test]
fn a_fake_sidecar_session_becomes_a_stored_transcript_with_linked_notes() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().to_path_buf(),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        sink.clone(),
    )
    .unwrap()
    .with_evidence_policy(latest_started);
    let meeting = meetings.create("Launch review").unwrap();

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the last utterance", || {
        meetings
            .detail(&meeting.id)
            .unwrap()
            .segments
            .iter()
            .any(|s| s.text.ends_with("on older Macs."))
    });
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.state, MeetingState::Stopped);
    let live = detail.revision.clone().unwrap();
    assert_eq!(
        (live.number, live.source, live.asr_model.as_deref()),
        (1, RevisionSource::Live, Some("parakeet-ultra"))
    );
    assert_eq!(texts(&detail.segments), FIXTURE_SEGMENTS.to_vec());
    assert_eq!(
        detail.gaps,
        vec![Gap {
            track: Track::System,
            start_s: 23.4,
            end_s: 24.0,
            reason: GapReason::DeviceChange
        }]
    );
    assert_eq!(
        sink.states(),
        vec![
            MeetingState::Recording,
            MeetingState::Recording,
            MeetingState::Recording,
            MeetingState::Stopped
        ]
    );

    let origin = detail.meeting.started_at_ms.unwrap();
    let blocks = vec![
        BlockInput {
            block_id: BlockId("b-friday".into()),
            typed_at_ms: Some(origin + 17_250),
            text: "Proposal by Friday".into(),
        },
        BlockInput {
            block_id: BlockId("b-agenda".into()),
            typed_at_ms: None,
            text: "Agenda".into(),
        },
    ];
    let links = meetings
        .save_notes(&meeting.id, serde_json::json!({"type": "doc"}), blocks)
        .unwrap();
    let friday = detail
        .segments
        .iter()
        .find(|s| s.text.starts_with("Can someone"))
        .unwrap();
    assert_eq!(
        links,
        vec![EvidenceLink {
            block_id: BlockId("b-friday".into()),
            segment_id: friday.id.clone(),
            kind: EvidenceKind::TypedDuring
        }]
    );
    let notes = meetings.detail(&meeting.id).unwrap().notes.unwrap();
    assert_eq!(notes.blocks[0].typed_at_s, Some(17.25));

    meetings.rebuild_transcript(&meeting.id).unwrap();
    let rebuilt = meetings.detail(&meeting.id).unwrap();
    let batch = rebuilt.revision.clone().unwrap();
    assert_eq!(
        (batch.number, batch.source, batch.asr_model.as_deref()),
        (2, RevisionSource::Batch, Some("parakeet-ultra"))
    );
    assert_eq!(texts(&rebuilt.segments), FIXTURE_SEGMENTS.to_vec());
    let rebuilt_friday = rebuilt
        .segments
        .iter()
        .find(|s| s.text.starts_with("Can someone"))
        .unwrap();
    assert_ne!(rebuilt_friday.id, friday.id);
    assert_eq!(
        rebuilt.notes.unwrap().number,
        1,
        "a relink seconds after the last save updates the open note revision"
    );
    assert_eq!(
        rebuilt
            .evidence
            .iter()
            .map(|l| &l.segment_id)
            .collect::<Vec<_>>(),
        vec![&rebuilt_friday.id]
    );
}

/// `fake-capture.mjs`, started in the empty folder `<work>/cwd`. It logs its arguments to `<work>/args.log` and
/// everything it reads on stdin to `<work>/stdin.log`.
fn logged_fake_capture(work: &Path) -> CaptureCommand {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let cwd = work.join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    script(
        work,
        "logged-fake.sh",
        &format!(
            "cd '{}'\nprintf '%s\\n' \"$*\" > '{}'\ntee '{}' | node '{}' \"$@\"",
            cwd.display(),
            work.join("args.log").display(),
            work.join("stdin.log").display(),
            repo.join("scripts/fake-capture.mjs").display()
        ),
    )
    .with_env("FAKE_CAPTURE_SPEED", "20")
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_memory_only_capture_keeps_its_transcript_and_no_audio() {
    let work = tempfile::tempdir().unwrap();
    let data = work.path().join("data");
    let meetings = Meetings::open(
        data.clone(),
        &MemoryKeys::default(),
        CaptureConfig::new(logged_fake_capture(work.path())),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();

    meetings
        .start_capture(&meeting.id, Some(RecordingMode::MemoryOnly))
        .unwrap();
    wait_until("the last utterance", || {
        meetings
            .detail(&meeting.id)
            .unwrap()
            .segments
            .iter()
            .any(|s| s.text.ends_with("on older Macs."))
    });
    meetings.stop_capture(&meeting.id).unwrap();

    let read = |name: &str| std::fs::read_to_string(work.path().join(name)).unwrap();
    assert_eq!(read("args.log"), "record --audio none\n");
    assert_eq!(
        read("stdin.log"),
        "{\"cmd\":\"stop\"}\n",
        "no key reaches the sidecar"
    );
    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        (
            detail.meeting.state,
            detail.meeting.recording_mode,
            detail.meeting.audio
        ),
        (
            MeetingState::Stopped,
            Some(RecordingMode::MemoryOnly),
            MeetingAudio::NotKept
        )
    );
    assert_eq!(texts(&detail.segments), FIXTURE_SEGMENTS.to_vec());
    assert_eq!(entries(&data.join("meetings")), NO_FILES, "no audio folder");
    assert_eq!(
        entries(&work.path().join("cwd")),
        NO_FILES,
        "the sidecar wrote no file"
    );
    assert_eq!(
        meetings
            .rebuild_transcript(&meeting.id)
            .unwrap_err()
            .to_string(),
        "invalid input: cannot rebuild the transcript: the meeting was recorded in memory only, so it kept no audio"
    );
}

const NO_FILES: [&str; 0] = [];

/// Logs the arguments and the first stdin line of each call. `record --out` makes empty sealed track files and a
/// manifest. `record` waits for `stop`.
fn logging_sidecar(dir: &Path, log: &Path) -> CaptureCommand {
    let stopped = r#"echo '{"type":"stopped","durationS":1,"files":{}}'"#;
    script(
        dir,
        "logs.sh",
        &format!(
            "read -r first\nprintf '%s\\n' \"$*\" \"$first\" >> '{}'\nif [ \"$2\" = --out ]; then\n  touch \"$3/mic.pcm.enc\" \"$3/system.pcm.enc\" \"$3/capture.json\"\nfi\nif [ \"$1\" = record ]; then\n  {STARTED}\n  read -r line\nfi\n{stopped}",
            log.display()
        ),
    )
}

/// The arguments and the first stdin line of each call to `logging_sidecar`.
fn calls(log: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    lines
        .chunks(2)
        .map(|call| (call[0].to_string(), call[1].to_string()))
        .collect()
}

/// The hex digits of a key command line. Panics on any other line.
fn key_in(line: &str) -> &str {
    let hex = line
        .strip_prefix(r#"{"cmd":"key","key":""#)
        .and_then(|rest| rest.strip_suffix(r#""}"#))
        .unwrap_or_else(|| panic!("not a key command: {line:?}"));
    assert!(
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "not 64 hex digits: {hex:?}"
    );
    hex
}

#[test]
fn each_meeting_gets_its_own_audio_key_on_stdin_and_rebuilds_from_its_sealed_files() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("calls.log");
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let first = meetings.create("First").unwrap();
    let second = meetings.create("Second").unwrap();
    for meeting in [&first, &second] {
        meetings.start_capture(&meeting.id, None).unwrap();
        meetings.stop_capture(&meeting.id).unwrap();
    }
    meetings.rebuild_transcript(&first.id).unwrap();

    let calls = calls(&log);
    let (one, two) = (&first.audio_dir, &second.audio_dir);
    assert_eq!(
        calls.iter().map(|(args, _)| args.as_str()).collect::<Vec<_>>(),
        [
            format!("record --out {one} --key stdin"),
            format!("record --out {two} --key stdin"),
            format!("transcribe --pcm {one}/mic.pcm.enc --track mic --reference {one}/system.pcm.enc --key stdin"),
            format!("transcribe --pcm {one}/system.pcm.enc --track system --speakers on --key stdin"),
        ]
    );
    let keys: Vec<&str> = calls.iter().map(|(_, stdin)| key_in(stdin)).collect();
    assert_eq!(keys, [keys[0], keys[1], keys[0], keys[0]]);
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn start_capture_without_a_mode_follows_the_recording_mode_setting() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("calls.log");
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let memory_only = Settings {
        recording_mode: RecordingMode::MemoryOnly,
        ..Settings::default()
    };
    meetings.set_settings(memory_only.clone()).unwrap();
    assert_eq!(meetings.settings().unwrap(), memory_only);
    let first = meetings.create("First").unwrap();
    meetings.start_capture(&first.id, None).unwrap();
    meetings.stop_capture(&first.id).unwrap();

    meetings.set_settings(Settings::default()).unwrap();
    let second = meetings.create("Second").unwrap();
    meetings.start_capture(&second.id, None).unwrap();
    meetings.stop_capture(&second.id).unwrap();

    let calls = calls(&log);
    assert_eq!(
        calls[0],
        (
            "record --audio none".to_string(),
            r#"{"cmd":"stop"}"#.to_string()
        )
    );
    assert_eq!(
        calls[1].0,
        format!("record --out {} --key stdin", second.audio_dir)
    );
    key_in(&calls[1].1);
    let modes: Vec<Option<RecordingMode>> = [&first, &second]
        .iter()
        .map(|m| meetings.detail(&m.id).unwrap().meeting.recording_mode)
        .collect();
    assert_eq!(
        modes,
        [
            Some(RecordingMode::MemoryOnly),
            Some(RecordingMode::Recoverable)
        ]
    );
}

#[test]
fn a_retention_outside_1_to_3650_days_is_refused_and_not_stored() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let keeping = |days| Settings {
        audio_retention: Retention::Days { days },
        ..Settings::default()
    };
    for days in [1, 3650] {
        meetings.set_settings(keeping(days)).unwrap();
        assert_eq!(meetings.settings().unwrap(), keeping(days));
    }
    for days in [0, 3651] {
        assert_eq!(
            meetings
                .set_settings(keeping(days))
                .unwrap_err()
                .to_string(),
            format!("invalid input: the audio retention must be 1 to 3650 days, not {days}")
        );
    }
    assert_eq!(meetings.settings().unwrap(), keeping(3650));
}

fn app(bundle_id: &str) -> AppRef {
    AppRef {
        bundle_id: BundleId::parse(bundle_id).unwrap(),
        name: format!("{bundle_id} app"),
    }
}

fn apps_scope(bundle_ids: &[&str]) -> CaptureScope {
    CaptureScope::Apps {
        apps: bundle_ids.iter().map(|id| app(id)).collect(),
    }
}

fn scoped(capture_scope: CaptureScope) -> Settings {
    Settings {
        capture_scope,
        ..Settings::default()
    }
}

#[test]
fn a_capture_scope_without_apps_or_with_more_than_32_is_refused_and_bircher_is_dropped() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let stored = || meetings.settings().unwrap().capture_scope;
    meetings
        .set_settings(scoped(apps_scope(&[
            "us.zoom.xos",
            "app.bircher.notes",
            "com.google.Chrome",
        ])))
        .unwrap();
    assert_eq!(
        stored(),
        apps_scope(&["us.zoom.xos", "com.google.Chrome"]),
        "Bircher is never in the scope"
    );
    let ids: Vec<String> = (1..=33).map(|n| format!("com.example.app{n}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    meetings
        .set_settings(scoped(apps_scope(&ids[..32])))
        .unwrap();
    assert_eq!(stored(), apps_scope(&ids[..32]));

    for (refused, message) in [
        (
            apps_scope(&[]),
            "invalid input: the capture scope must name at least one app other than Bircher",
        ),
        (
            apps_scope(&["app.bircher.notes"]),
            "invalid input: the capture scope must name at least one app other than Bircher",
        ),
        (
            apps_scope(&ids),
            "invalid input: the capture scope can name at most 32 apps, not 33",
        ),
    ] {
        let e = meetings.set_settings(scoped(refused)).unwrap_err();
        assert_eq!(e.to_string(), message);
        assert!(matches!(e, Error::Invalid(_)), "{e:?}");
    }
    assert_eq!(
        stored(),
        apps_scope(&ids[..32]),
        "a refused scope is not stored"
    );
    meetings.set_settings(scoped(CaptureScope::All)).unwrap();
    assert_eq!(stored(), CaptureScope::All);
}

#[test]
fn a_capture_passes_the_bundle_ids_of_an_apps_scope_and_keeps_the_scope_it_started_with() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("calls.log");
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let zoom_and_chrome = apps_scope(&["us.zoom.xos", "com.google.Chrome"]);
    meetings
        .set_settings(scoped(zoom_and_chrome.clone()))
        .unwrap();
    let scoped_meeting = meetings.create("Scoped").unwrap();
    meetings.start_capture(&scoped_meeting.id, None).unwrap();
    meetings.set_settings(scoped(CaptureScope::All)).unwrap();
    meetings.stop_capture(&scoped_meeting.id).unwrap();
    let all = meetings.create("All").unwrap();
    meetings.start_capture(&all.id, None).unwrap();
    meetings.stop_capture(&all.id).unwrap();
    let draft = meetings.create("Draft").unwrap();

    let calls = calls(&log);
    assert_eq!(
        calls
            .iter()
            .map(|(args, _)| args.as_str())
            .collect::<Vec<_>>(),
        [
            format!(
                "record --out {} --key stdin --system-apps us.zoom.xos,com.google.Chrome",
                scoped_meeting.audio_dir
            ),
            format!("record --out {} --key stdin", all.audio_dir),
        ]
    );
    let scope_of = |m: &Meeting| meetings.detail(&m.id).unwrap().meeting.capture_scope;
    assert_eq!(
        [&scoped_meeting, &all, &draft].map(scope_of),
        [Some(zoom_and_chrome), Some(CaptureScope::All), None]
    );
    let json = |m: &Meeting| serde_json::to_value(meetings.detail(&m.id).unwrap()).unwrap();
    assert_eq!(
        json(&scoped_meeting)["meeting"]["captureScope"],
        serde_json::json!({"kind": "apps", "apps": [
            {"bundleId": "us.zoom.xos", "name": "us.zoom.xos app"},
            {"bundleId": "com.google.Chrome", "name": "com.google.Chrome app"}
        ]})
    );
    assert_eq!(
        json(&draft)["meeting"]["captureScope"],
        serde_json::Value::Null
    );
}

const TRACK_FILES: [&str; 3] = ["capture.json", "mic.pcm.enc", "system.pcm.enc"];

#[test]
fn the_sweep_deletes_the_audio_and_the_key_once_the_retention_days_have_passed() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let keys = MemoryKeys::default();
    let meetings = Meetings::open(
        dir.clone(),
        &keys,
        CaptureConfig::new(logging_sidecar(data.path(), &data.path().join("calls.log"))),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let done = meetings.create("Done").unwrap();
    meetings.start_capture(&done.id, None).unwrap();
    meetings.stop_capture(&done.id).unwrap();
    let live = meetings.create("Live").unwrap();
    meetings.start_capture(&live.id, None).unwrap();
    wait_until("the live capture started", || {
        meetings
            .detail(&live.id)
            .unwrap()
            .meeting
            .started_at_ms
            .is_some()
    });
    let audio = |id: &MeetingId| meetings.detail(id).unwrap().meeting.audio;
    let ended = meetings
        .detail(&done.id)
        .unwrap()
        .meeting
        .ended_at_ms
        .unwrap();
    assert_eq!(
        audio(&done.id),
        MeetingAudio::Kept {
            delete_after_ms: Some(ended + 7 * DAY_MS)
        }
    );

    assert_eq!(meetings.sweep_audio(ended + 6 * DAY_MS).unwrap(), NO_IDS);
    assert_eq!(entries(Path::new(&done.audio_dir)), TRACK_FILES);

    assert_eq!(
        meetings.sweep_audio(ended + 8 * DAY_MS).unwrap(),
        std::slice::from_ref(&done.id)
    );
    assert!(!Path::new(&done.audio_dir).exists());
    assert_eq!(
        audio(&done.id),
        MeetingAudio::Deleted {
            at_ms: ended + 8 * DAY_MS
        }
    );
    assert_eq!(
        entries(Path::new(&live.audio_dir)),
        TRACK_FILES,
        "a recording meeting keeps its audio"
    );
    assert_eq!(
        audio(&live.id),
        MeetingAudio::Kept {
            delete_after_ms: None
        }
    );
    meetings.stop_capture(&live.id).unwrap();
    drop(meetings);

    let store = Store::open(&dir.join("bircher.db"), &keys.load().unwrap().unwrap()).unwrap();
    assert_eq!(store.audio_key(&done.id).unwrap(), None);
    assert!(store.audio_key(&live.id).unwrap().is_some());
}

const NO_IDS: [MeetingId; 0] = [];

#[test]
fn forever_keeps_the_audio_and_a_shorter_retention_deletes_it_at_once() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let ended = now_ms() - 2 * DAY_MS;
    let folder = milestone_1_data_folder(&dir, ended);
    let meetings = Meetings::open(
        dir,
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let id = MeetingId("old".into());
    let audio = || meetings.detail(&id).unwrap().meeting.audio;
    assert_eq!(
        audio(),
        MeetingAudio::Kept {
            delete_after_ms: Some(ended + 7 * DAY_MS)
        }
    );

    let keeping = |audio_retention| Settings {
        audio_retention,
        ..Settings::default()
    };
    meetings.set_settings(keeping(Retention::Forever)).unwrap();
    assert_eq!(
        audio(),
        MeetingAudio::Kept {
            delete_after_ms: None
        }
    );
    assert_eq!(meetings.sweep_audio(ended + 3650 * DAY_MS).unwrap(), NO_IDS);
    assert_eq!(entries(&folder), ["capture.json", "mic.pcm", "system.pcm"]);

    let before = now_ms();
    meetings
        .set_settings(keeping(Retention::Days { days: 1 }))
        .unwrap();
    assert!(!folder.exists());
    assert!(
        matches!(audio(), MeetingAudio::Deleted { at_ms } if (before..=now_ms()).contains(&at_ms)),
        "{:?}",
        audio()
    );
}

#[test]
fn the_sweep_at_launch_deletes_plain_audio_from_before_encryption() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let folder = milestone_1_data_folder(&dir, 1_764_190_040_000);
    assert_eq!(entries(&folder), ["capture.json", "mic.pcm", "system.pcm"]);

    let before = now_ms();
    let meetings = Meetings::open(
        dir.clone(),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    assert!(!folder.exists());
    assert_eq!(entries(&dir.join("meetings")), NO_FILES);
    let meeting = meetings.detail(&MeetingId("old".into())).unwrap().meeting;
    assert_eq!(meeting.recording_mode, Some(RecordingMode::Recoverable));
    assert!(
        matches!(meeting.audio, MeetingAudio::Deleted { at_ms } if (before..=now_ms()).contains(&at_ms)),
        "{:?}",
        meeting.audio
    );
}

/// Records the fixture session and saves a note that links to it.
fn recorded_with_a_note(meetings: &Meetings, title: &str) -> Meeting {
    let meeting = meetings.create(title).unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the last utterance", || {
        let segments = meetings.detail(&meeting.id).unwrap().segments;
        segments.iter().any(|s| s.text.ends_with("on older Macs."))
    });
    meetings.stop_capture(&meeting.id).unwrap();
    let origin = meetings.detail(&meeting.id).unwrap().meeting.started_at_ms;
    let block = BlockInput {
        block_id: BlockId("b-friday".into()),
        typed_at_ms: Some(origin.unwrap() + 17_250),
        text: "Proposal by Friday".into(),
    };
    let links = meetings
        .save_notes(&meeting.id, serde_json::json!({"type": "doc"}), vec![block])
        .unwrap();
    assert_eq!(links.len(), 1);
    meeting
}

#[test]
fn delete_removes_one_meeting_with_all_its_data_and_keeps_the_others() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap()
    .with_evidence_policy(latest_started);
    let gone = recorded_with_a_note(&meetings, "Gone");
    let kept = recorded_with_a_note(&meetings, "Kept");
    let kept_before = meetings.detail(&kept.id).unwrap();
    std::fs::create_dir_all(&gone.audio_dir).unwrap();
    std::fs::write(Path::new(&gone.audio_dir).join("mic.pcm.enc"), b"sealed").unwrap();

    meetings.delete(&gone.id).unwrap();

    assert!(!Path::new(&gone.audio_dir).exists());
    let titles: Vec<String> = meetings
        .list()
        .unwrap()
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert_eq!(titles, ["Kept"]);
    let not_found = format!("not found: meeting {}", gone.id);
    assert_eq!(
        meetings.detail(&gone.id).unwrap_err().to_string(),
        not_found
    );
    assert_eq!(
        meetings.delete(&gone.id).unwrap_err().to_string(),
        not_found
    );
    let kept_after = meetings.detail(&kept.id).unwrap();
    assert_eq!(texts(&kept_after.segments), FIXTURE_SEGMENTS.to_vec());
    assert_eq!(kept_after.evidence, kept_before.evidence);
    assert_eq!(kept_after.evidence.len(), 1);
    assert_eq!(kept_after.gaps, kept_before.gaps);

    let draft = meetings.create("Draft").unwrap();
    meetings.delete(&draft.id).unwrap();
    assert_eq!(meetings.list().unwrap().len(), 1);
}

#[test]
fn delete_refuses_a_meeting_that_is_recording() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &data.path().join("calls.log"))),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let live = meetings.create("Live").unwrap();
    meetings.start_capture(&live.id, None).unwrap();
    wait_until("the live capture started", || {
        meetings
            .detail(&live.id)
            .unwrap()
            .meeting
            .started_at_ms
            .is_some()
    });
    assert_eq!(
        meetings.delete(&live.id).unwrap_err().to_string(),
        "invalid input: cannot delete a meeting that is recording. Stop the recording first"
    );
    assert_eq!(entries(Path::new(&live.audio_dir)), TRACK_FILES);
    meetings.stop_capture(&live.id).unwrap();
    meetings.delete(&live.id).unwrap();
    assert!(!Path::new(&live.audio_dir).exists());
    assert_eq!(meetings.list().unwrap().len(), 0);
}

#[test]
fn delete_audio_removes_the_files_can_run_again_and_refuses_a_recording_meeting() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &data.path().join("calls.log"))),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let done = meetings.create("Done").unwrap();
    meetings.start_capture(&done.id, None).unwrap();
    meetings.stop_capture(&done.id).unwrap();
    let live = meetings.create("Live").unwrap();
    meetings.start_capture(&live.id, None).unwrap();
    wait_until("the live capture started", || {
        meetings
            .detail(&live.id)
            .unwrap()
            .meeting
            .started_at_ms
            .is_some()
    });

    assert_eq!(
        meetings.delete_audio(&live.id).unwrap_err().to_string(),
        "invalid input: cannot delete the audio of a meeting that is recording"
    );
    assert_eq!(entries(Path::new(&live.audio_dir)), TRACK_FILES);
    assert_eq!(
        meetings
            .rebuild_transcript(&live.id)
            .unwrap_err()
            .to_string(),
        "invalid input: cannot rebuild the transcript: the meeting is still recording"
    );

    let before = now_ms();
    meetings.delete_audio(&done.id).unwrap();
    assert!(!Path::new(&done.audio_dir).exists());
    let deleted = meetings.detail(&done.id).unwrap().meeting.audio;
    assert!(
        matches!(deleted, MeetingAudio::Deleted { at_ms } if (before..=now_ms()).contains(&at_ms)),
        "{deleted:?}"
    );
    meetings.delete_audio(&done.id).unwrap();
    assert_eq!(
        meetings.detail(&done.id).unwrap().meeting.audio,
        deleted,
        "a second delete changes nothing"
    );
    assert_eq!(
        meetings
            .rebuild_transcript(&done.id)
            .unwrap_err()
            .to_string(),
        "invalid input: cannot rebuild the transcript: the audio of the meeting was deleted"
    );
    meetings.stop_capture(&live.id).unwrap();
}

#[test]
fn a_delete_that_crashed_after_removing_files_is_finished_by_the_next_sweep() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &data.path().join("calls.log"))),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let mut recorded = Vec::new();
    for title in ["Half removed", "All removed"] {
        let meeting = meetings.create(title).unwrap();
        meetings.start_capture(&meeting.id, None).unwrap();
        meetings.stop_capture(&meeting.id).unwrap();
        recorded.push(meeting);
    }
    let (half, all) = (&recorded[0], &recorded[1]);
    std::fs::remove_file(Path::new(&half.audio_dir).join("mic.pcm.enc")).unwrap();
    std::fs::remove_dir_all(&all.audio_dir).unwrap();
    let ended = |m: &Meeting| meetings.detail(&m.id).unwrap().meeting.ended_at_ms.unwrap();
    assert_eq!(
        meetings.detail(&all.id).unwrap().meeting.audio,
        MeetingAudio::Kept {
            delete_after_ms: Some(ended(all) + 7 * DAY_MS)
        }
    );
    assert_eq!(
        meetings
            .rebuild_transcript(&all.id)
            .unwrap_err()
            .to_string(),
        format!("not found: audio files in {}", all.audio_dir)
    );

    let now = ended(all) + 8 * DAY_MS;
    let mut swept = meetings.sweep_audio(now).unwrap();
    swept.sort();
    let mut expected = vec![half.id.clone(), all.id.clone()];
    expected.sort();
    assert_eq!(swept, expected);
    for meeting in [half, all] {
        assert!(!Path::new(&meeting.audio_dir).exists());
        assert_eq!(
            meetings.detail(&meeting.id).unwrap().meeting.audio,
            MeetingAudio::Deleted { at_ms: now }
        );
    }
}

/// The schema milestone 1 wrote: schema version 2, no encryption.
const MILESTONE_1_SCHEMA: &str = r#"
CREATE TABLE meetings (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  started_at_ms INTEGER,
  ended_at_ms INTEGER,
  timezone TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('draft', 'recording', 'stopped', 'interrupted')),
  audio_dir TEXT NOT NULL
);
CREATE TABLE capture_gaps (
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  track TEXT NOT NULL,
  start_s REAL NOT NULL,
  end_s REAL NOT NULL,
  reason TEXT NOT NULL
);
CREATE TABLE transcript_revisions (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  number INTEGER NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('live', 'batch')),
  asr_model TEXT,
  created_at_ms INTEGER NOT NULL,
  UNIQUE (meeting_id, number)
);
CREATE TABLE transcript_segments (
  id TEXT PRIMARY KEY,
  revision_id INTEGER NOT NULL REFERENCES transcript_revisions(id),
  track TEXT NOT NULL,
  start_s REAL NOT NULL,
  end_s REAL NOT NULL,
  text TEXT NOT NULL,
  words_json TEXT NOT NULL,
  closed INTEGER NOT NULL CHECK (closed IN (0, 1))
);
CREATE INDEX transcript_segments_revision ON transcript_segments (revision_id, start_s);
CREATE TABLE note_revisions (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  number INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('human', 'generated')),
  doc_json TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL DEFAULT 0,
  UNIQUE (meeting_id, number)
);
CREATE TABLE note_blocks (
  note_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  block_id TEXT NOT NULL,
  typed_at_s REAL,
  text TEXT NOT NULL,
  PRIMARY KEY (note_revision_id, block_id)
);
CREATE TABLE evidence_links (
  note_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  block_id TEXT NOT NULL,
  segment_id TEXT NOT NULL REFERENCES transcript_segments(id),
  kind TEXT NOT NULL CHECK (kind IN ('typed_during', 'cited')),
  PRIMARY KEY (note_revision_id, block_id, segment_id)
);
PRAGMA user_version = 2;
"#;

/// A data folder as milestone 1 left it: a plain version-2 database with the stopped meeting `old`, which ended at
/// `ended_ms`, and its plain track files and manifest. Returns the meeting's audio folder.
fn milestone_1_data_folder(dir: &Path, ended_ms: i64) -> PathBuf {
    let audio = dir.join("meetings/old");
    std::fs::create_dir_all(&audio).unwrap();
    for name in ["mic.pcm", "system.pcm", "capture.json"] {
        std::fs::write(audio.join(name), b"").unwrap();
    }
    let old = rusqlite::Connection::open(dir.join("bircher.db")).unwrap();
    old.pragma_update(None, "journal_mode", "WAL").unwrap();
    old.execute_batch(MILESTONE_1_SCHEMA).unwrap();
    old.execute(
        "INSERT INTO meetings VALUES ('old', 'Before encryption', 1, ?2, ?3, 'UTC', 'stopped', ?1)",
        rusqlite::params![audio.to_str().unwrap(), ended_ms - 40_000, ended_ms],
    )
    .unwrap();
    audio
}

#[test]
fn a_meeting_recorded_before_encryption_rebuilds_from_its_plain_files() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let audio = milestone_1_data_folder(&dir, now_ms() - HOUR_MS);

    let log = data.path().join("calls.log");
    let meetings = Meetings::open(
        dir.clone(),
        &MemoryKeys::default(),
        CaptureConfig::new(logging_sidecar(data.path(), &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    assert_eq!(
        DatabaseFile::at(&dir.join("bircher.db")).unwrap(),
        DatabaseFile::Encrypted
    );
    let id = MeetingId("old".into());
    meetings.rebuild_transcript(&id).unwrap();

    let audio = audio.display();
    assert_eq!(
        calls(&log),
        [
            (
                format!(
                    "transcribe --pcm {audio}/mic.pcm --track mic --reference {audio}/system.pcm"
                ),
                String::new()
            ),
            (
                format!("transcribe --pcm {audio}/system.pcm --track system --speakers on"),
                String::new()
            ),
        ]
    );
    let rebuilt = meetings.detail(&id).unwrap().revision.unwrap();
    assert_eq!((rebuilt.number, rebuilt.source), (1, RevisionSource::Batch));
}

fn open_error(dir: &Path, keys: &dyn KeyStore) -> String {
    match Meetings::open(
        dir.to_path_buf(),
        keys,
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    ) {
        Ok(_) => panic!("{} opened", dir.display()),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_data_folder_opens_only_with_its_database_key() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let keys = MemoryKeys::default();
    let open = |keys: &dyn KeyStore| {
        Meetings::open(
            dir.clone(),
            keys,
            CaptureConfig::new(fake_capture()),
            Arc::new(Collect::default()),
        )
        .unwrap()
    };
    open(&keys).create("Quarterly pricing review").unwrap();
    let titles: Vec<String> = open(&keys)
        .list()
        .unwrap()
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert_eq!(titles, ["Quarterly pricing review"]);

    let db = dir.join("bircher.db");
    let before = std::fs::read(&db).unwrap();
    let other = MemoryKeys::default();
    other.add(&DataKey::generate().unwrap()).unwrap();
    assert_eq!(
        open_error(&dir, &MemoryKeys::default()),
        "key: the database is encrypted and no database key is stored"
    );
    assert_eq!(
        open_error(&dir, &other),
        format!("key: the key does not open the database {}", db.display())
    );
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

#[test]
fn one_core_at_a_time_opens_a_data_folder() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("data");
    let keys = MemoryKeys::default();
    let open = || {
        Meetings::open(
            dir.clone(),
            &keys,
            CaptureConfig::new(fake_capture()),
            Arc::new(Collect::default()),
        )
    };
    let first = open().unwrap();
    first.create("Quarterly pricing review").unwrap();
    assert_eq!(
        open_error(&dir, &keys),
        format!(
            "data folder: {} is already open in another Bircher process",
            dir.display()
        )
    );

    drop(first);
    let titles: Vec<String> = open()
        .unwrap()
        .list()
        .unwrap()
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert_eq!(titles, ["Quarterly pricing review"]);
}

#[test]
fn a_sidecar_that_dies_without_stopped_interrupts_the_meeting() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let command = script(
        data.path(),
        "dies.sh",
        &format!(
            "read -r key\n{STARTED}\necho '{}'\nexit 3",
            r#"{"type":"words","track":"mic","committed":[{"w":"Hello.","s":1.0,"e":1.4,"c":0.9}],"provisional":[]}"#
        ),
    );
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(command),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("").unwrap();
    assert_eq!(meeting.title, "Untitled meeting");

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the interrupted state", || {
        sink.states().last() == Some(&MeetingState::Interrupted)
    });

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.state, MeetingState::Interrupted);
    assert_eq!(
        texts(&detail.segments),
        vec![(Track::Mic, "Hello.", 1.0, 1.4, true)]
    );
    meetings.stop_capture(&meeting.id).unwrap();
    assert_eq!(
        meetings
            .start_capture(&meeting.id, None)
            .unwrap_err()
            .to_string(),
        "cannot start recording a meeting that is interrupted"
    );
}

#[test]
fn a_sidecar_that_ignores_stop_is_killed_after_the_timeout() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let command = script(
        data.path(),
        "hangs.sh",
        &format!("{STARTED}\nexec sleep 60"),
    );
    let config = CaptureConfig {
        stop_timeout: Duration::from_millis(300),
        ..CaptureConfig::new(command)
    };
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        config,
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Hangs").unwrap();

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the started event", || {
        meetings
            .detail(&meeting.id)
            .unwrap()
            .meeting
            .started_at_ms
            .is_some()
    });
    let asked = Instant::now();
    meetings.stop_capture(&meeting.id).unwrap();

    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "stop took {:?}",
        asked.elapsed()
    );
    assert_eq!(
        meetings.detail(&meeting.id).unwrap().meeting.state,
        MeetingState::Interrupted
    );
}

#[test]
fn unknown_and_malformed_lines_are_skipped() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let body = [
        "read -r key".to_string(),
        STARTED.to_string(),
        r#"echo '{"type":"diarization","speaker":2}'"#.into(),
        "echo 'not json'".into(),
        r#"echo '{"type":"words","track":"system","committed":[{"w":"Still","s":2.0,"e":2.3,"c":0.9},{"w":"here.","s":2.4,"e":2.7,"c":0.9}],"provisional":[{"w":"and","s":3.0,"e":3.2,"c":0.5}]}'"#.into(),
        r#"echo '{"type":"stopped","durationS":3.5,"files":{}}'"#.into(),
    ]
    .join("\n");
    let command = script(data.path(), "noisy.sh", &body);
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(command),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Noisy").unwrap();

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the stopped state", || {
        sink.states().last() == Some(&MeetingState::Stopped)
    });

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        texts(&detail.segments),
        vec![(Track::System, "Still here.", 2.0, 2.7, true)]
    );
    let provisional: Vec<(Track, usize)> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| {
            if let CoreEvent::Provisional(p) = e {
                Some((p.track, p.words.len()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        provisional,
        vec![(Track::System, 1), (Track::Mic, 0), (Track::System, 0)]
    );
}

#[test]
fn a_recording_left_behind_by_a_crash_is_interrupted_at_the_next_launch() {
    let data = tempfile::tempdir().unwrap();
    let dir: PathBuf = data.path().join("data");
    let keys = MemoryKeys::default();
    let command = script(
        data.path(),
        "crashes-later.sh",
        &format!("{STARTED}\nexec sleep 2"),
    );
    let id = {
        let meetings = Meetings::open(
            dir.clone(),
            &keys,
            CaptureConfig::new(command.clone()),
            Arc::new(Collect::default()),
        )
        .unwrap();
        let meeting = meetings.create("Crash").unwrap();
        meetings.start_capture(&meeting.id, None).unwrap();
        assert_eq!(
            meetings.detail(&meeting.id).unwrap().meeting.state,
            MeetingState::Recording
        );
        meeting.id
    };
    let relaunched = Meetings::open(
        dir,
        &keys,
        CaptureConfig::new(command),
        Arc::new(Collect::default()),
    )
    .unwrap();
    assert_eq!(
        relaunched.detail(&id).unwrap().meeting.state,
        MeetingState::Interrupted
    );
}

/// Logs every stdin line to `$STDIN_LOG`, the key line first. Answers `pause` with a span from 5.5 s, `resume` with
/// its end at 10.0 s and `stop` with the end of an open span at 12.0 s, as the protocol says: a `pause` event, one
/// `gap` for each track when the span ends, and a `resume` event only for `resume`.
fn pausing_sidecar(dir: &Path, log: &Path) -> CaptureCommand {
    let body = r#"read -r key
printf '%s\n' "$key" >> "$STDIN_LOG"
STARTED
since=
gaps() {
  if [ -n "$since" ]; then
    for track in mic system; do
      echo "{\"type\":\"gap\",\"track\":\"$track\",\"start\":$since,\"end\":$1,\"reason\":\"$reason\"}"
    done
  fi
  since=
}
while read -r line; do
  printf '%s\n' "$line" >> "$STDIN_LOG"
  case "$line" in
    *'"cmd":"pause"'*)
      reason=$(printf '%s\n' "$line" | sed 's/.*"reason":"\([a-z]*\)".*/\1/')
      since=5.5
      echo "{\"type\":\"pause\",\"t\":5.5,\"reason\":\"$reason\"}" ;;
    *'"cmd":"resume"'*)
      gaps 10.0
      echo '{"type":"resume","t":10.0}' ;;
    *'"cmd":"stop"'*) break ;;
  esac
done
gaps 12.0
echo '{"type":"stopped","durationS":12.0,"files":{}}'"#
        .replace("STARTED", STARTED);
    script(dir, "pauses.sh", &body).with_env("STDIN_LOG", log)
}

fn stdin_lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// After a resume the sidecar keeps the mic silent this much longer (docs/capture-protocol.md).
const MIC_GUARD_S: f64 = 0.5;

fn span_gaps(reason: GapReason, start_s: f64, end_s: f64) -> Vec<Gap> {
    Track::ALL
        .into_iter()
        .map(|track| Gap {
            track,
            start_s,
            end_s,
            reason,
        })
        .collect()
}

/// Pauses a capture for `reason`, resumes and stops it, and checks what every view shows on the way. `name` is the
/// JSON name of `reason`, and `gap` the reason of the gaps the span leaves.
fn a_span_reaches_the_sidecar_and_every_view_shows_it(
    reason: PauseReason,
    name: &str,
    gap: GapReason,
) {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("stdin.log");
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(pausing_sidecar(data.path(), &log)),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    let in_detail = || meetings.detail(&meeting.id).unwrap().pause;
    let in_list = || {
        meetings
            .list()
            .unwrap()
            .into_iter()
            .find(|m| m.id == meeting.id)
            .unwrap()
            .pause
    };
    let detail_json = || serde_json::to_value(meetings.detail(&meeting.id).unwrap()).unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();

    meetings.pause_capture(&meeting.id, reason).unwrap();
    wait_until("the pause event", || in_detail().is_some());
    let span = Some(Pause {
        reason,
        since_s: 5.5,
    });
    assert_eq!((in_detail(), in_list()), (span, span));
    assert_eq!(
        detail_json()["pause"],
        serde_json::json!({"reason": name, "sinceS": 5.5})
    );

    meetings.resume_capture(&meeting.id).unwrap();
    wait_until("the resume event", || in_detail().is_none());
    assert_eq!(in_list(), None);
    meetings.stop_capture(&meeting.id).unwrap();

    let lines = stdin_lines(&log);
    key_in(&lines[0]);
    assert_eq!(
        lines[1..],
        [
            format!(r#"{{"cmd":"pause","reason":"{name}"}}"#).as_str(),
            r#"{"cmd":"resume"}"#,
            r#"{"cmd":"stop"}"#
        ]
    );
    assert_eq!(
        sink.state_events(),
        [
            (MeetingState::Recording, None),
            (MeetingState::Recording, span),
            (MeetingState::Recording, None),
            (MeetingState::Stopped, None)
        ]
    );
    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.gaps, span_gaps(gap, 5.5, 10.0));
    assert_eq!((detail.pause, in_list()), (None, None));
    assert_eq!(detail_json()["pause"], serde_json::Value::Null);
}

#[test]
fn pause_and_resume_reach_the_sidecar_and_every_view_shows_the_span_it_reports() {
    a_span_reaches_the_sidecar_and_every_view_shows_it(
        PauseReason::Paused,
        "paused",
        GapReason::Paused,
    );
}

#[test]
fn a_private_span_reaches_the_sidecar_and_every_view_shows_its_reason() {
    a_span_reaches_the_sidecar_and_every_view_shows_it(
        PauseReason::Private,
        "private",
        GapReason::Private,
    );
}

/// Logs the stdin lines after the key to `$STDIN_LOG` and answers no command until `stop`.
fn silent_sidecar(dir: &Path, log: &Path) -> CaptureCommand {
    let body = r#"read -r key
STARTED
while read -r line; do
  printf '%s\n' "$line" >> "$STDIN_LOG"
  case "$line" in *'"cmd":"stop"'*) break ;; esac
done
echo '{"type":"stopped","durationS":12.0,"files":{}}'"#
        .replace("STARTED", STARTED);
    script(dir, "silent.sh", &body).with_env("STDIN_LOG", log)
}

#[test]
fn no_view_shows_a_span_until_the_sidecar_reports_it() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("stdin.log");
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(silent_sidecar(data.path(), &log)),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();

    meetings
        .pause_capture(&meeting.id, PauseReason::Private)
        .unwrap();
    wait_until("the sidecar read the pause command", || {
        log.exists() && stdin_lines(&log) == [r#"{"cmd":"pause","reason":"private"}"#]
    });
    assert_eq!(meetings.detail(&meeting.id).unwrap().pause, None);
    assert_eq!(meetings.list().unwrap()[0].pause, None);
    meetings.stop_capture(&meeting.id).unwrap();

    assert_eq!(
        sink.state_events(),
        [
            (MeetingState::Recording, None),
            (MeetingState::Stopped, None)
        ]
    );
}

#[test]
fn pause_and_resume_of_a_meeting_that_is_not_recording_are_invalid() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("stdin.log");
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(pausing_sidecar(data.path(), &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let draft = meetings.create("Draft").unwrap();
    let stopped = meetings.create("Stopped").unwrap();
    meetings.start_capture(&stopped.id, None).unwrap();
    meetings.stop_capture(&stopped.id).unwrap();

    for (meeting, state) in [(&draft, "draft"), (&stopped, "stopped")] {
        for refused in [
            meetings.pause_capture(&meeting.id, PauseReason::Paused),
            meetings.resume_capture(&meeting.id),
        ] {
            let e = refused.unwrap_err();
            assert_eq!(
                e.to_string(),
                format!("invalid input: the meeting is {state}, not recording")
            );
            assert!(matches!(e, Error::Invalid(_)), "{e:?}");
        }
    }
    assert_eq!(
        stdin_lines(&log)[1..],
        [r#"{"cmd":"stop"}"#],
        "no command reached the sidecar"
    );
}

#[test]
fn a_capture_that_stops_during_a_span_ends_the_span_with_it() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(pausing_sidecar(data.path(), &data.path().join("stdin.log"))),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    meetings
        .pause_capture(&meeting.id, PauseReason::Paused)
        .unwrap();
    wait_until("the pause event", || {
        meetings.detail(&meeting.id).unwrap().pause.is_some()
    });

    meetings.stop_capture(&meeting.id).unwrap();

    let span = Some(Pause {
        reason: PauseReason::Paused,
        since_s: 5.5,
    });
    assert_eq!(
        sink.state_events(),
        [
            (MeetingState::Recording, None),
            (MeetingState::Recording, span),
            (MeetingState::Stopped, None)
        ]
    );
    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        (
            detail.meeting.state,
            detail.pause,
            meetings.list().unwrap()[0].pause
        ),
        (MeetingState::Stopped, None, None)
    );
    assert_eq!(detail.gaps, span_gaps(GapReason::Paused, 5.5, 12.0));
}

#[test]
fn a_sidecar_that_dies_during_a_span_still_leaves_its_gaps() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let command = script(
        data.path(),
        "dies-in-span.sh",
        &format!(
            "read -r key\n{STARTED}\necho '{}'\necho '{}'\nexit 3",
            r#"{"type":"pause","t":5.5,"reason":"private"}"#,
            r#"{"type":"level","t":7.0,"levels":{"mic":0.0,"system":0.0}}"#
        ),
    );
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(command),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the interrupted state", || {
        sink.states().last() == Some(&MeetingState::Interrupted)
    });

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        (detail.meeting.state, detail.pause),
        (MeetingState::Interrupted, None)
    );
    assert_eq!(detail.gaps, span_gaps(GapReason::Private, 5.5, 7.0));
}

#[test]
fn a_command_after_stop_is_refused_and_never_written() {
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("stdin.log");
    let body = r#"read -r key
STARTED
while read -r line; do
  printf '%s\n' "$line" >> "$STDIN_LOG"
  case "$line" in *'"cmd":"stop"'*) break ;; esac
done
sleep 1
echo '{"type":"stopped","durationS":12.0,"files":{}}'"#
        .replace("STARTED", STARTED);
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(script(data.path(), "slow-stop.sh", &body).with_env("STDIN_LOG", &log)),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();

    std::thread::scope(|scope| {
        let stopping = scope.spawn(|| meetings.stop_capture(&meeting.id));
        wait_until("the sidecar read stop", || {
            log.exists() && stdin_lines(&log) == [r#"{"cmd":"stop"}"#]
        });
        for refused in [
            meetings.pause_capture(&meeting.id, PauseReason::Paused),
            meetings.resume_capture(&meeting.id),
        ] {
            let e = refused.unwrap_err();
            assert_eq!(e.to_string(), "invalid input: the capture is stopping");
            assert!(matches!(e, Error::Invalid(_)), "{e:?}");
        }
        stopping.join().unwrap().unwrap();
    });
    assert_eq!(stdin_lines(&log), [r#"{"cmd":"stop"}"#]);
}

#[test]
fn the_scope_the_sidecar_reports_reaches_every_view_until_the_capture_ends() {
    let data = tempfile::tempdir().unwrap();
    let scope_line = r#"{"type":"scope","all":false,"apps":[{"bundleId":"us.zoom.xos","name":"zoom.us","running":true,"playing":true},{"bundleId":"com.google.Chrome","name":"com.google.Chrome","running":false,"playing":false}]}"#;
    let body = format!(
        "read -r key\n{STARTED}\necho '{scope_line}'\nwhile read -r line; do\n  case \"$line\" in *'\"cmd\":\"stop\"'*) break ;; esac\ndone\necho '{}'",
        r#"{"type":"stopped","durationS":12.0,"files":{}}"#
    );
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(script(data.path(), "scope.sh", &body)),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    let capturing = || meetings.detail(&meeting.id).unwrap().capturing;
    let capturing_json = || {
        serde_json::to_value(meetings.detail(&meeting.id).unwrap()).unwrap()["capturing"].clone()
    };
    assert_eq!(capturing_json(), serde_json::Value::Null, "a draft");

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the scope event", || capturing().is_some());
    let apps_json = serde_json::json!([
        {"bundleId": "us.zoom.xos", "name": "zoom.us", "running": true, "playing": true},
        {"bundleId": "com.google.Chrome", "name": "com.google.Chrome", "running": false, "playing": false}
    ]);
    assert_eq!(
        capturing_json(),
        serde_json::json!({"all": false, "apps": apps_json})
    );
    meetings.stop_capture(&meeting.id).unwrap();

    assert_eq!(capturing(), None);
    assert_eq!(capturing_json(), serde_json::Value::Null);
    let scope_events: Vec<(&str, serde_json::Value)> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, CoreEvent::Scope(_)))
        .map(|e| (e.name(), serde_json::to_value(e).unwrap()))
        .collect();
    assert_eq!(
        scope_events,
        [(
            "capture:scope",
            serde_json::json!({"meetingId": meeting.id.0, "all": false, "apps": apps_json})
        )]
    );
}

#[test]
fn the_fake_sidecar_reports_the_scope_it_was_given() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let not_running = |bundle_id: &str| ScopeApp {
        bundle_id: bundle_id.into(),
        name: bundle_id.into(),
        running: false,
        playing: false,
    };
    for (scope, expected) in [
        (
            apps_scope(&["us.zoom.xos", "com.google.Chrome"]),
            LiveScope {
                all: false,
                apps: vec![not_running("us.zoom.xos"), not_running("com.google.Chrome")],
            },
        ),
        (
            CaptureScope::All,
            LiveScope {
                all: true,
                apps: vec![],
            },
        ),
    ] {
        meetings.set_settings(scoped(scope)).unwrap();
        let meeting = meetings.create("Launch review").unwrap();
        meetings.start_capture(&meeting.id, None).unwrap();
        let capturing = || meetings.detail(&meeting.id).unwrap().capturing;
        wait_until("the scope event", || capturing().is_some());
        assert_eq!(capturing(), Some(expected));
        meetings.stop_capture(&meeting.id).unwrap();
    }
}

#[test]
fn list_apps_returns_the_apps_the_fake_sidecar_lists() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let running = |bundle_id: &str, name: &str, playing| RunningApp {
        bundle_id: bundle_id.into(),
        name: name.into(),
        playing,
    };
    assert_eq!(
        meetings.list_apps().unwrap(),
        [
            running("com.google.Chrome", "Google Chrome", true),
            running("com.microsoft.teams2", "Microsoft Teams", false),
            running("us.zoom.xos", "zoom.us", false),
        ]
    );
}

#[test]
fn list_apps_fails_when_the_sidecar_does_not_answer_in_time_or_fails() {
    let data = tempfile::tempdir().unwrap();
    let open = |config: CaptureConfig| {
        Meetings::open(
            data.path()
                .join(config.command.to_string().replace('/', "_")),
            &MemoryKeys::default(),
            config,
            Arc::new(Collect::default()),
        )
        .unwrap()
    };
    let hangs = open(CaptureConfig {
        apps_timeout: Duration::from_millis(300),
        ..CaptureConfig::new(script(data.path(), "hangs.sh", "exec sleep 60"))
    });
    let start = Instant::now();
    assert_eq!(
        hangs.list_apps().unwrap_err().to_string(),
        "capture: bircher-capture apps did not answer in 300ms"
    );
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    let fails = open(CaptureConfig::new(script(
        data.path(),
        "fails.sh",
        r#"echo '{"type":"error","code":"bad_arguments","message":"unknown subcommand","fatal":true}'
exit 2"#,
    )));
    assert_eq!(
        fails.list_apps().unwrap_err().to_string(),
        "capture: bircher-capture apps failed: bad_arguments: unknown subcommand"
    );
    let silent = open(CaptureConfig::new(script(
        data.path(),
        "silent.sh",
        "exit 0",
    )));
    assert_eq!(
        silent.list_apps().unwrap_err().to_string(),
        "capture: bircher-capture apps printed no apps event"
    );
}

type TrackWord = (Track, String, f64, f64);

/// The committed words and the level times of `fixtures/capture-session.ndjson`.
fn fixture_words_and_level_times() -> (Vec<TrackWord>, Vec<f64>) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let text = std::fs::read_to_string(repo.join("fixtures/capture-session.ndjson")).unwrap();
    let (mut words, mut levels) = (Vec::new(), Vec::new());
    for line in text.lines() {
        match parse_line(line).unwrap() {
            SidecarEvent::Words {
                track, committed, ..
            } => words.extend(committed.into_iter().map(|w| (track, w.w, w.s, w.e))),
            SidecarEvent::Level { t, .. } => levels.push(t),
            _ => {}
        }
    }
    (words, levels)
}

fn by_track_and_start(words: &mut [TrackWord]) {
    words.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.total_cmp(&b.2)));
}

#[test]
fn the_fake_sidecar_drops_the_words_and_levels_of_a_span_and_reports_its_gaps() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().to_path_buf(),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture()),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();
    let detail = || meetings.detail(&meeting.id).unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the first mic words", || {
        detail().segments.iter().any(|s| s.track == Track::Mic)
    });
    meetings
        .pause_capture(&meeting.id, PauseReason::Private)
        .unwrap();
    wait_until("the pause event", || detail().pause.is_some());
    // 0.3 s of wall time is 6 s of session time at FAKE_CAPTURE_SPEED 20.
    std::thread::sleep(Duration::from_millis(300));
    meetings.resume_capture(&meeting.id).unwrap();
    wait_until("the resume event", || detail().pause.is_none());
    wait_until("the last utterance", || {
        detail()
            .segments
            .iter()
            .any(|s| s.text.ends_with("on older Macs."))
    });
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = detail();
    let spans: Vec<Gap> = detail
        .gaps
        .iter()
        .filter(|g| g.reason == GapReason::Private)
        .cloned()
        .collect();
    let (start, end) = (spans[1].start_s, spans[1].end_s);
    let mut gaps = span_gaps(GapReason::Private, start, end);
    gaps[0].end_s = end + MIC_GUARD_S;
    assert_eq!(spans, gaps);
    assert!(end - start >= 5.0, "the span lasts {:.2} s", end - start);
    let span = Some(Pause {
        reason: PauseReason::Private,
        since_s: start,
    });
    assert!(
        sink.state_events().windows(2).any(|w| w
            == [
                (MeetingState::Recording, span),
                (MeetingState::Recording, None)
            ]),
        "{:?}",
        sink.state_events()
    );

    let (fixture, level_times) = fixture_words_and_level_times();
    let mut expected: Vec<_> = fixture
        .iter()
        .filter(|(track, _, s, e)| {
            let end = if *track == Track::Mic {
                end + MIC_GUARD_S
            } else {
                end
            };
            *e <= start || *s >= end
        })
        .cloned()
        .collect();
    assert!(
        expected.len() < fixture.len(),
        "the span covers fixture words"
    );
    let mut stored: Vec<_> = detail
        .segments
        .iter()
        .flat_map(|s| s.words.iter().map(|w| (s.track, w.w.clone(), w.s, w.e)))
        .collect();
    by_track_and_start(&mut expected);
    by_track_and_start(&mut stored);
    assert_eq!(stored, expected);

    let inside = |t: f64| start < t && t < end;
    let silent = Levels {
        mic: Some(0.0),
        system: Some(0.0),
    };
    let levels_inside: Vec<Levels> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::Level(p) if inside(p.t) => Some(p.levels),
            _ => None,
        })
        .collect();
    let fixture_levels_inside = level_times.iter().filter(|t| inside(**t)).count();
    assert!(fixture_levels_inside >= 9, "{fixture_levels_inside} levels");
    assert_eq!(levels_inside, vec![silent; fixture_levels_inside]);
}

fn sleep_events(sink: &Collect) -> Vec<(&'static str, serde_json::Value)> {
    sink.0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, CoreEvent::Sleep(_)))
        .map(|e| (e.name(), serde_json::to_value(e).unwrap()))
        .collect()
}

fn linked_texts<'a>(detail: &'a MeetingDetail, block: &str) -> Vec<&'a str> {
    detail
        .evidence
        .iter()
        .filter(|l| l.block_id.0 == block)
        .filter_map(|l| detail.segments.iter().find(|s| s.id == l.segment_id))
        .map(|s| s.text.as_str())
        .collect()
}

const PRICING_OPEN: &str = "Let's leave pricing open and revisit it next week.";
const OLDER_MACS: &str = "Okay. One blocker is the audio permission prompt on older Macs.";

#[test]
fn a_sleep_is_stored_and_sent_and_a_note_typed_after_it_links_at_its_session_time() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().to_path_buf(),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture().with_env("FAKE_CAPTURE_SLEEP", "20+95")),
        sink.clone(),
    )
    .unwrap()
    .with_evidence_policy(latest_started);
    let meeting = meetings.create("Launch review").unwrap();
    let asleep = Sleep {
        at_s: 20.0,
        slept_s: 95.0,
        ended: false,
    };

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the sleep", || {
        !meetings.detail(&meeting.id).unwrap().sleeps.is_empty()
    });
    assert_eq!(meetings.detail(&meeting.id).unwrap().sleeps, vec![asleep]);
    let origin = meetings
        .detail(&meeting.id)
        .unwrap()
        .meeting
        .started_at_ms
        .unwrap();
    // Wall-clock stamps: 28 s of session time after the origin is 123 s of wall-clock time after it.
    let blocks = vec![
        BlockInput {
            block_id: BlockId("b-friday".into()),
            typed_at_ms: Some(origin + 17_250),
            text: "Proposal by Friday".into(),
        },
        BlockInput {
            block_id: BlockId("b-pricing".into()),
            typed_at_ms: Some(origin + 123_000),
            text: "Pricing stays open".into(),
        },
    ];
    meetings
        .save_notes(&meeting.id, serde_json::json!({"type": "doc"}), blocks)
        .unwrap();
    wait_until("the last utterance", || {
        meetings
            .detail(&meeting.id)
            .unwrap()
            .segments
            .iter()
            .any(|s| s.text == OLDER_MACS)
    });
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.state, MeetingState::Stopped);
    assert_eq!(detail.sleeps, vec![asleep]);
    assert_eq!(
        serde_json::to_value(&detail).unwrap()["sleeps"],
        serde_json::json!([{"atS": 20.0, "sleptS": 95.0, "ended": false}])
    );
    assert_eq!(
        sleep_events(&sink),
        [(
            "capture:sleep",
            serde_json::json!({"meetingId": meeting.id.0, "sleep": {"atS": 20.0, "sleptS": 95.0, "ended": false}})
        )]
    );
    let restart = |track| Gap {
        track,
        start_s: 20.0,
        end_s: 20.3,
        reason: GapReason::DeviceChange,
    };
    assert_eq!(
        detail.gaps,
        vec![
            restart(Track::Mic),
            restart(Track::System),
            Gap {
                track: Track::System,
                start_s: 23.4,
                end_s: 24.0,
                reason: GapReason::DeviceChange
            }
        ]
    );
    assert_eq!(texts(&detail.segments), FIXTURE_SEGMENTS.to_vec());

    let notes = detail.notes.clone().unwrap();
    assert_eq!(
        notes
            .blocks
            .iter()
            .map(|b| b.typed_at_s)
            .collect::<Vec<_>>(),
        [Some(17.25), Some(28.0)]
    );
    assert_eq!(
        (
            linked_texts(&detail, "b-friday"),
            linked_texts(&detail, "b-pricing")
        ),
        (
            vec!["Can someone send the revised proposal by Friday?"],
            vec![PRICING_OPEN]
        ),
        "the relink at the stop"
    );
    let unconverted = latest_started(123.0, &detail.segments);
    assert_eq!(
        detail
            .segments
            .iter()
            .filter(|s| unconverted.contains(&s.id))
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [OLDER_MACS],
        "the stamp without the sleep taken off links the wrong passage"
    );

    meetings.rebuild_transcript(&meeting.id).unwrap();
    let rebuilt = meetings.detail(&meeting.id).unwrap();
    assert_eq!(rebuilt.revision.as_ref().unwrap().number, 2);
    assert_eq!(rebuilt.sleeps, vec![asleep]);
    assert_eq!(linked_texts(&rebuilt, "b-pricing"), [PRICING_OPEN]);
    assert!(rebuilt
        .evidence
        .iter()
        .all(|l| rebuilt.segments.iter().any(|s| s.id == l.segment_id)));
}

#[test]
fn a_sleep_that_ends_the_recording_leaves_a_stopped_meeting_with_its_sleep_row() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().to_path_buf(),
        &MemoryKeys::default(),
        CaptureConfig::new(fake_capture().with_env("FAKE_CAPTURE_SLEEP", "20+400/ended")),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Launch review").unwrap();

    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the end of the recording", || {
        sink.states().last() == Some(&MeetingState::Stopped)
    });

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.state, MeetingState::Stopped);
    assert!(detail.meeting.ended_at_ms.is_some());
    let ended = Sleep {
        at_s: 20.0,
        slept_s: 400.0,
        ended: true,
    };
    assert_eq!(detail.sleeps, vec![ended]);
    assert_eq!(
        sleep_events(&sink),
        [(
            "capture:sleep",
            serde_json::json!({"meetingId": meeting.id.0, "sleep": {"atS": 20.0, "sleptS": 400.0, "ended": true}})
        )]
    );
    assert_eq!(
        detail.gaps,
        vec![],
        "no source starts again after the sleep"
    );
    assert_eq!(texts(&detail.segments), FIXTURE_SEGMENTS[..4].to_vec());
    assert_eq!(detail.capturing, None);
    meetings.stop_capture(&meeting.id).unwrap();
    assert_eq!(
        meetings.detail(&meeting.id).unwrap().meeting.state,
        MeetingState::Stopped
    );
}

/// A sidecar with two remote voices. `record` reports voice A in slot 0 and voice B in slot 1. It commits
/// "Bye." before the window that holds it, and sends that window after the stop. `transcribe` reports the
/// same words with the two slots the other way round.
fn two_voice_sidecar(dir: &Path) -> CaptureCommand {
    let words = |track: &str, words: &[(&str, f64, f64)]| {
        let committed: Vec<String> = words
            .iter()
            .map(|(w, s, e)| format!(r#"{{"w":"{w}","s":{s},"e":{e},"c":0.9}}"#))
            .collect();
        format!(
            r#"echo '{{"type":"words","track":"{track}","committed":[{}],"provisional":[]}}'"#,
            committed.join(",")
        )
    };
    let window = |start: f64, end: f64, spans: &[(u8, f64, f64)]| {
        let spans: Vec<String> = spans
            .iter()
            .map(|(speaker, s, e)| format!(r#"{{"speaker":{speaker},"start":{s},"end":{e}}}"#))
            .collect();
        format!(
            r#"echo '{{"type":"speakers","track":"system","start":{start},"end":{end},"spans":[{}]}}'"#,
            spans.join(",")
        )
    };
    let remote = [
        ("Ship", 0.5, 0.8),
        ("it", 0.8, 1.0),
        ("Friday.", 1.0, 1.5),
        ("Agreed.", 1.7, 2.2),
        ("Thanks.", 2.5, 2.9),
    ];
    let bye = [("Bye.", 4.2, 4.5)];
    let own = words("mic", &[("Okay.", 2.0, 2.3)]);
    let record = [
        r#"echo '{"type":"started","startedAtUnixMs":1764190000000,"sampleRate":16000,"tracks":["mic","system"],"model":"parakeet-ultra","audioDir":"x","speakers":["system"]}'"#.to_string(),
        r#"echo '{"type":"level","t":4.6,"levels":{"mic":0.1,"system":0.1}}'"#.into(),
        window(0.0, 4.0, &[(0, 0.5, 2.0), (1, 2.1, 4.0)]),
        words("system", &remote),
        words("system", &bye),
        own.clone(),
        "read -r line".into(),
        window(4.0, 6.0, &[(0, 4.3, 4.9)]),
    ]
    .join("\n  ");
    let transcribe_system = [
        window(0.0, 4.0, &[(1, 0.5, 2.0), (0, 2.1, 4.0)]),
        window(4.0, 6.0, &[(1, 4.3, 4.9)]),
        words("system", &[&remote[..], &bye[..]].concat()),
    ]
    .join("\n  ");
    let stopped = r#"echo '{"type":"stopped","durationS":6,"files":{}}'"#;
    script(
        dir,
        "voices.sh",
        &format!(
            "read -r key\nif [ \"$1\" = record ]; then\n  touch \"$3/mic.pcm.enc\" \"$3/system.pcm.enc\"\n  {record}\nelif [ \"$5\" = system ]; then\n  {transcribe_system}\nelse\n  {own}\nfi\n{stopped}"
        ),
    )
}

fn spoken(segments: &[Segment]) -> Vec<(Track, Option<u8>, &str)> {
    segments
        .iter()
        .map(|s| (s.track, s.speaker, s.text.as_str()))
        .collect()
}

fn named(track: Track, speaker: u8, name: &str) -> Participant {
    Participant {
        track,
        speaker,
        name: name.into(),
    }
}

#[test]
fn the_system_track_splits_at_each_speaker_and_a_word_waits_for_its_window() {
    let data = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(two_voice_sidecar(data.path())),
        sink.clone(),
    )
    .unwrap();
    let meeting = meetings.create("Voices").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the mic segment", || {
        let segments = meetings.detail(&meeting.id).unwrap().segments;
        segments.iter().any(|s| s.track == Track::Mic)
    });

    // Without the speakers, the pauses of 0.2 s and 0.3 s keep the five remote words in one segment.
    let live = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        spoken(&live.segments),
        vec![
            (Track::System, Some(0), "Ship it Friday."),
            (Track::System, Some(1), "Agreed. Thanks."),
            (Track::Mic, None, "Okay."),
        ]
    );
    let waiting: Vec<String> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|e| match e {
            CoreEvent::Provisional(p) if p.track == Track::System => {
                Some(p.words.iter().map(|w| w.w.clone()).collect())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(waiting, ["Bye."]);

    // A name given during the recording goes into the revision that the capture writes.
    meetings
        .rename_speaker(&meeting.id, Track::System, 1, " Priya ")
        .unwrap();
    let renamed = meetings.detail(&meeting.id).unwrap();
    assert_eq!(renamed.revision.as_ref().unwrap().number, 1);
    assert_eq!(renamed.participants, [named(Track::System, 1, "Priya")]);

    meetings.stop_capture(&meeting.id).unwrap();
    let stopped = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        spoken(&stopped.segments),
        vec![
            (Track::System, Some(0), "Ship it Friday."),
            (Track::System, Some(1), "Agreed. Thanks."),
            (Track::Mic, None, "Okay."),
            (Track::System, Some(0), "Bye."),
        ]
    );
    assert_eq!(stopped.participants, [named(Track::System, 1, "Priya")]);
}

#[test]
fn a_rename_after_the_recording_is_a_new_revision_and_the_notes_link_to_it() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(two_voice_sidecar(data.path())),
        Arc::new(Collect::default()),
    )
    .unwrap()
    .with_evidence_policy(latest_started);
    let meeting = meetings.create("Voices").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the mic segment", || {
        let segments = meetings.detail(&meeting.id).unwrap().segments;
        segments.iter().any(|s| s.track == Track::Mic)
    });
    meetings.stop_capture(&meeting.id).unwrap();
    let block = BlockInput {
        block_id: BlockId("b-ship".into()),
        typed_at_ms: Some(1_764_190_000_000 + 1_900),
        text: "Ship Friday".into(),
    };
    meetings
        .save_notes(&meeting.id, serde_json::json!({"type": "doc"}), vec![block])
        .unwrap();
    let first = meetings.detail(&meeting.id).unwrap();
    let first_revision = first.revision.clone().unwrap();
    assert_eq!((first_revision.number, first_revision.corrects), (1, None));

    meetings
        .rename_speaker(&meeting.id, Track::System, 1, "Priya")
        .unwrap();

    let second = meetings.detail(&meeting.id).unwrap();
    let second_revision = second.revision.clone().unwrap();
    assert_eq!(
        (
            second_revision.number,
            second_revision.source,
            second_revision.corrects
        ),
        (2, RevisionSource::Live, Some(first_revision.id))
    );
    assert_eq!(second.participants, [named(Track::System, 1, "Priya")]);
    assert_eq!(spoken(&second.segments), spoken(&first.segments));
    assert!(second
        .segments
        .iter()
        .all(|s| first.segments.iter().all(|old| old.id != s.id)));
    // The note was typed at 1.9 s. Its link moves to the copy of the segment that started at 1.7 s.
    let linked = |detail: &MeetingDetail| -> Vec<String> {
        detail
            .evidence
            .iter()
            .map(|link| {
                let segment = detail.segments.iter().find(|s| s.id == link.segment_id);
                segment
                    .expect("the link names a segment of the latest revision")
                    .text
                    .clone()
            })
            .collect()
    };
    assert_eq!(linked(&first), ["Agreed. Thanks."]);
    assert_eq!(linked(&second), ["Agreed. Thanks."]);

    // The same name again changes nothing. Another name and no name are one revision each.
    meetings
        .rename_speaker(&meeting.id, Track::System, 1, "Priya")
        .unwrap();
    assert_eq!(
        meetings
            .detail(&meeting.id)
            .unwrap()
            .revision
            .unwrap()
            .number,
        2
    );
    meetings
        .rename_speaker(&meeting.id, Track::System, 0, "George")
        .unwrap();
    meetings
        .rename_speaker(&meeting.id, Track::System, 1, "")
        .unwrap();
    let fourth = meetings.detail(&meeting.id).unwrap();
    assert_eq!(fourth.revision.as_ref().unwrap().number, 4);
    assert_eq!(fourth.participants, [named(Track::System, 0, "George")]);
    assert_eq!(meetings.speaker_names().unwrap(), ["George", "Priya"]);

    for (speaker, name, reason) in [
        (
            7,
            "Sam".to_string(),
            "invalid input: the transcript has no speaker 7 on the system track",
        ),
        (
            0,
            "x".repeat(81),
            "invalid input: a speaker name has at most 80 characters",
        ),
    ] {
        let refused = meetings.rename_speaker(&meeting.id, Track::System, speaker, &name);
        assert_eq!(refused.unwrap_err().to_string(), reason);
    }
    assert_eq!(
        meetings
            .detail(&meeting.id)
            .unwrap()
            .revision
            .unwrap()
            .number,
        4
    );
}

#[test]
fn a_rebuild_labels_the_speakers_again_and_a_name_follows_its_voice() {
    let data = tempfile::tempdir().unwrap();
    let meetings = Meetings::open(
        data.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(two_voice_sidecar(data.path())),
        Arc::new(Collect::default()),
    )
    .unwrap();
    let meeting = meetings.create("Voices").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the mic segment", || {
        let segments = meetings.detail(&meeting.id).unwrap().segments;
        segments.iter().any(|s| s.track == Track::Mic)
    });
    meetings.stop_capture(&meeting.id).unwrap();
    meetings
        .rename_speaker(&meeting.id, Track::System, 0, "George")
        .unwrap();

    meetings.rebuild_transcript(&meeting.id).unwrap();

    let rebuilt = meetings.detail(&meeting.id).unwrap();
    let revision = rebuilt.revision.clone().unwrap();
    assert_eq!(
        (revision.number, revision.source, revision.corrects),
        (3, RevisionSource::Batch, None)
    );
    // The batch run has the two voices in the other slots. George said "Ship it Friday." and "Bye.".
    assert_eq!(
        spoken(&rebuilt.segments),
        vec![
            (Track::System, Some(1), "Ship it Friday."),
            (Track::System, Some(0), "Agreed. Thanks."),
            (Track::Mic, None, "Okay."),
            (Track::System, Some(1), "Bye."),
        ]
    );
    assert_eq!(rebuilt.participants, [named(Track::System, 1, "George")]);
}
