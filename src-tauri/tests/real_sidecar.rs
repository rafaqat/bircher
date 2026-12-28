//! The real core against the real Swift sidecar and Parakeet, fed by synthesized audio instead of devices.
//!
//! Needs `scripts/build-sidecar.sh` and the cached Parakeet Ultra and LocalVQE models, so it is ignored by
//! default: `cargo test --test real_sidecar -- --ignored --nocapture`

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;

struct Ignore;

impl EventSink for Ignore {
    fn emit(&self, _: CoreEvent) {}
}

const SYSTEM: [&str; 2] = [
    "Priya suggested we move the beta to March 15.",
    "We have not decided who owns pricing.",
];
const OWN: &str = "I can send the revised proposal by Friday.";

/// Starts the Kokoro echo scenario: two remote sentences that leak into the mic at 35% gain, then the user's
/// own sentence at 11 s. The sidecar writes its process id to `<work>/sidecar.pid`.
fn start_echo_scenario(
    mode: RecordingMode,
    extra_args: &str,
) -> (tempfile::TempDir, Meetings, Meeting) {
    start_echo_scenario_with(mode, extra_args, Settings::default())
}

fn start_echo_scenario_with(
    mode: RecordingMode,
    extra_args: &str,
    settings: Settings,
) -> (tempfile::TempDir, Meetings, Meeting) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let sidecar = repo.join("native/BircherCapture/.build/release/bircher-capture");
    assert!(sidecar.exists(), "run scripts/build-sidecar.sh first");
    let work = tempfile::tempdir().unwrap();
    let audio = work.path().join("audio");
    let made = Command::new("python3")
        .arg(repo.join("scripts/make-echo-audio.py"))
        .arg(&audio)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let wrapper = work.path().join("capture.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec '{}' \"$@\" --replay-mic '{}' --replay-system '{}' --replay-speed 2 {extra_args}\n",
            work.path().join("sidecar.pid").display(),
            sidecar.display(),
            audio.join("mic.wav").display(),
            audio.join("system.wav").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let meetings = Meetings::open(
        work.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(CaptureCommand::at(wrapper)),
        Arc::new(Ignore),
    )
    .unwrap();
    meetings.set_settings(settings).unwrap();
    let meeting = meetings.create("Echo check").unwrap();
    meetings.start_capture(&meeting.id, Some(mode)).unwrap();
    (work, meetings, meeting)
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet model"]
fn the_real_sidecar_reports_the_capture_scope_the_core_passes() {
    let app = |id: &str| AppRef {
        bundle_id: BundleId::parse(id).unwrap(),
        name: id.into(),
    };
    let scope = CaptureScope::Apps {
        apps: vec![app("us.zoom.xos"), app("com.google.Chrome")],
    };
    let settings = Settings {
        capture_scope: scope.clone(),
        ..Settings::default()
    };
    let (_work, meetings, meeting) =
        start_echo_scenario_with(RecordingMode::MemoryOnly, "", settings);
    let capturing = || meetings.detail(&meeting.id).unwrap().capturing;
    wait_until("the scope event", || capturing().is_some());
    let live = capturing().unwrap();
    println!("capturing: {live:?}");
    assert!(!live.all);
    assert_eq!(
        live.apps
            .iter()
            .map(|a| a.bundle_id.as_str())
            .collect::<Vec<_>>(),
        ["us.zoom.xos", "com.google.Chrome"]
    );
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(
        (detail.meeting.capture_scope, detail.capturing),
        (Some(scope), None)
    );
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet model"]
fn the_real_sidecar_makes_a_meeting_with_a_transcript_from_an_audio_file() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let sidecar = repo.join("native/BircherCapture/.build/release/bircher-capture");
    assert!(sidecar.exists(), "run scripts/build-sidecar.sh first");
    let work = tempfile::tempdir().unwrap();
    let audio = work.path().join("audio");
    let made = Command::new("python3")
        .arg(repo.join("scripts/make-echo-audio.py"))
        .arg(&audio)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let meetings = Meetings::open(
        work.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(CaptureCommand::at(sidecar)),
        Arc::new(Ignore),
    )
    .unwrap();

    // The two remote sentences of the echo scenario, as a file of a meeting.
    let file = audio.join("system.wav");
    let id = meetings.import_audio(&file).unwrap();
    let detail = meetings.detail(&id).unwrap();
    let text: Vec<&str> = detail.segments.iter().map(|s| s.text.as_str()).collect();
    println!("import: {text:?}");
    assert_eq!(detail.meeting.title, "system");
    assert_eq!(detail.meeting.state, MeetingState::Stopped);
    assert!(detail.segments.iter().all(|s| s.track == Track::System));
    let all = text.join(" ");
    for sentence in SYSTEM {
        assert!(all.contains(sentence), "{sentence:?} is not in {all:?}");
    }
    // The track file is sealed: the words of the audio are not readable in it, and it opens with the key.
    let track = Path::new(&detail.meeting.audio_dir).join("system.pcm.enc");
    assert!(std::fs::metadata(&track).unwrap().len() > 100_000);
    meetings.rebuild_transcript(&id).unwrap();
}

/// Records the echo scenario for 10 s and stops.
fn record_echo_scenario(
    mode: RecordingMode,
    extra_args: &str,
) -> (tempfile::TempDir, Meetings, MeetingDetail) {
    let (work, meetings, meeting) = start_echo_scenario(mode, extra_args);
    std::thread::sleep(Duration::from_secs(10));
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = meetings.detail(&meeting.id).unwrap();
    assert_eq!(detail.meeting.state, MeetingState::Stopped);
    println!(
        "system: {:?}\nmic: {:?}\nechoes: {:?}",
        on(&detail, Track::System),
        on(&detail, Track::Mic),
        detail.echoes
    );
    assert_eq!(on(&detail, Track::System), SYSTEM);
    (work, meetings, detail)
}

fn on(detail: &MeetingDetail, track: Track) -> Vec<&str> {
    detail
        .segments
        .iter()
        .filter(|s| s.track == track)
        .map(|s| s.text.as_str())
        .collect()
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra and LocalVQE models"]
fn real_sidecar_removes_the_echo_from_the_mic_and_links_notes_to_the_users_sentence() {
    let (_work, meetings, detail) = record_echo_scenario(RecordingMode::Recoverable, "");
    let audio = Path::new(&detail.meeting.audio_dir);
    for track in ["mic", "system"] {
        let sealed = std::fs::read(audio.join(format!("{track}.pcm.enc"))).unwrap();
        assert_eq!(
            sealed.get(..8),
            Some(&b"BIRCHER1"[..]),
            "{track}.pcm.enc is sealed"
        );
        assert!(
            !audio.join(format!("{track}.pcm")).exists(),
            "the sidecar writes no plain {track}.pcm"
        );
    }
    assert_eq!(
        on(&detail, Track::Mic),
        [OWN],
        "echo cancellation leaves only the user's own sentence on the mic track"
    );
    let own = detail
        .segments
        .iter()
        .find(|s| s.track == Track::Mic)
        .unwrap();
    assert!(detail.echoes.is_empty());
    assert!(
        (10.2..=11.3).contains(&own.start_s),
        "the user's sentence, spoken at 11.0 s, starts at {:.2} s",
        own.start_s
    );

    let meeting = &detail.meeting;
    let origin = meeting.started_at_ms.unwrap();
    let typed = meetings
        .save_notes(
            &meeting.id,
            serde_json::json!({"type": "doc", "content": [
                {"type": "heading", "attrs": {"level": 2, "blockId": "b0", "typedAt": null},
                 "content": [{"type": "text", "text": "Launch review"}]},
                {"type": "paragraph", "attrs": {"blockId": "b1", "typedAt": origin + 13_000},
                 "content": [{"type": "text", "text": "I send the proposal Friday"}]}
            ]}),
            vec![
                BlockInput {
                    block_id: BlockId("b0".into()),
                    typed_at_ms: None,
                    text: "Launch review".into(),
                },
                BlockInput {
                    block_id: BlockId("b1".into()),
                    typed_at_ms: Some(origin + 13_000),
                    text: "I send the proposal Friday".into(),
                },
            ],
        )
        .unwrap();
    if let Some(path) = std::env::var_os("BIRCHER_FIXTURE_OUT") {
        let detail = meetings.detail(&meeting.id).unwrap();
        std::fs::write(path, serde_json::to_string_pretty(&detail).unwrap()).unwrap();
    }
    let linked: Vec<&SegmentId> = typed.iter().map(|l| &l.segment_id).collect();
    println!("linked: {linked:?}");
    assert!(
        linked.contains(&&own.id),
        "the note links the user's sentence"
    );
    let beta = detail
        .segments
        .iter()
        .find(|s| s.track == Track::System && s.text.starts_with("Priya"))
        .unwrap();
    assert!(
        !linked.contains(&&beta.id),
        "the note does not cite the remark 9 s before the user's sentence"
    );

    let started = Instant::now();
    meetings.rebuild_transcript(&meeting.id).unwrap();
    let rebuilt = meetings.detail(&meeting.id).unwrap();
    println!("batch rebuild took {:.1}s", started.elapsed().as_secs_f64());
    assert_eq!(
        rebuilt.revision.as_ref().unwrap().source,
        RevisionSource::Batch
    );
    assert_eq!(on(&rebuilt, Track::System), SYSTEM);
    assert_eq!(
        on(&rebuilt, Track::Mic),
        [OWN],
        "the rebuild cleans the raw mic file with the system file"
    );
    let rebuilt_own = rebuilt
        .segments
        .iter()
        .find(|s| s.track == Track::Mic)
        .unwrap();
    assert!(
        (rebuilt_own.start_s - own.start_s).abs() < 0.1,
        "live ({:.2} s) and rebuilt ({:.2} s) cleaning keep the user's sentence at the same time",
        own.start_s,
        rebuilt_own.start_s
    );
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra model"]
fn real_sidecar_without_echo_cancellation_flags_the_leaked_mic_segments() {
    let (_work, _meetings, detail) =
        record_echo_scenario(RecordingMode::Recoverable, "--echo-cancel off");
    let mut expected = SYSTEM.to_vec();
    expected.push(OWN);
    assert_eq!(
        on(&detail, Track::Mic),
        expected,
        "the two leaked sentences stay two mic segments"
    );
    for segment in detail.segments.iter().filter(|s| s.track == Track::Mic) {
        assert_eq!(
            detail.echoes.contains_key(&segment.id),
            segment.text != OWN,
            "mic segment {:?} is flagged as echo only if it repeats the system track",
            segment.text
        );
    }
}

/// Every file under `dir` whose name contains `pcm`.
fn pcm_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(pcm_files(&path));
        } else if path.file_name().unwrap().to_string_lossy().contains("pcm") {
            found.push(path);
        }
    }
    found
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra and LocalVQE models"]
fn real_sidecar_in_memory_only_mode_leaves_no_audio_file() {
    let (work, _meetings, detail) = record_echo_scenario(RecordingMode::MemoryOnly, "");
    assert_eq!(
        on(&detail, Track::Mic),
        [OWN],
        "echo cancellation leaves only the user's own sentence on the mic track"
    );
    assert_eq!(detail.meeting.audio, MeetingAudio::NotKept);
    assert_eq!(pcm_files(&work.path().join("data")), Vec::<PathBuf>::new());
    assert!(
        !Path::new(&detail.meeting.audio_dir).exists(),
        "no audio folder for the meeting"
    );
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra and LocalVQE models"]
fn a_killed_real_sidecar_leaves_an_interrupted_meeting_that_rebuilds() {
    let (work, meetings, meeting) = start_echo_scenario(RecordingMode::Recoverable, "");
    // At replay speed 2, both system sentences are spoken 8 s into the capture.
    std::thread::sleep(Duration::from_secs(8));
    let pid = std::fs::read_to_string(work.path().join("sidecar.pid")).unwrap();
    let kill = Command::new("kill")
        .args(["-KILL", pid.trim()])
        .status()
        .unwrap();
    assert!(kill.success(), "kill -KILL {pid} failed");

    let deadline = Instant::now() + Duration::from_secs(15);
    let detail = loop {
        let detail = meetings.detail(&meeting.id).unwrap();
        if detail.meeting.state != MeetingState::Recording {
            break detail;
        }
        assert!(
            Instant::now() < deadline,
            "the meeting still records 15 s after the kill"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(detail.meeting.state, MeetingState::Interrupted);
    assert!(
        matches!(
            detail.meeting.audio,
            MeetingAudio::Kept {
                delete_after_ms: Some(_)
            }
        ),
        "{:?}",
        detail.meeting.audio
    );

    meetings.rebuild_transcript(&meeting.id).unwrap();
    let rebuilt = meetings.detail(&meeting.id).unwrap();
    println!(
        "system: {:?}\nmic: {:?}",
        on(&rebuilt, Track::System),
        on(&rebuilt, Track::Mic)
    );
    assert_eq!(
        rebuilt.revision.as_ref().unwrap().source,
        RevisionSource::Batch
    );
    assert_eq!(on(&rebuilt, Track::System).first(), Some(&SYSTEM[0]));
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Sleeps until `session_s` of session time. The session clock is the wall clock from the origin.
fn sleep_until_session_time(origin_ms: i64, session_s: f64) {
    let at = std::time::UNIX_EPOCH
        + Duration::from_millis(origin_ms as u64)
        + Duration::from_secs_f64(session_s);
    if let Ok(left) = at.duration_since(std::time::SystemTime::now()) {
        std::thread::sleep(left);
    }
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra and LocalVQE models"]
fn a_paused_span_has_a_gap_and_no_words_with_the_real_sidecar() {
    // A span is in session time. At a replay speed above 1 the audio runs ahead of the session clock, so this
    // test replays in real time. The last `--replay-speed` wins.
    let (_work, meetings, meeting) =
        start_echo_scenario(RecordingMode::Recoverable, "--replay-speed 1");
    let pause = || meetings.detail(&meeting.id).unwrap().pause;
    let mut origin = None;
    wait_until("the started event", || {
        origin = meetings.detail(&meeting.id).unwrap().meeting.started_at_ms;
        origin.is_some()
    });
    let origin = origin.unwrap();

    // The second system sentence, from about 6.9 s, falls inside the span.
    sleep_until_session_time(origin, 5.5);
    meetings
        .pause_capture(&meeting.id, PauseReason::Paused)
        .unwrap();
    wait_until("the pause event", || pause().is_some());
    println!("pause: {:?}", pause());
    assert_eq!(pause().map(|p| p.reason), Some(PauseReason::Paused));
    sleep_until_session_time(origin, 10.0);
    meetings.resume_capture(&meeting.id).unwrap();
    wait_until("the resume event", || pause().is_none());
    sleep_until_session_time(origin, 20.0);
    meetings.stop_capture(&meeting.id).unwrap();

    let detail = meetings.detail(&meeting.id).unwrap();
    println!(
        "system: {:?}\nmic: {:?}\ngaps: {:?}",
        on(&detail, Track::System),
        on(&detail, Track::Mic),
        detail.gaps
    );
    assert_eq!(
        (detail.meeting.state, detail.pause),
        (MeetingState::Stopped, None)
    );
    assert_eq!(on(&detail, Track::System), [SYSTEM[0]]);
    assert_eq!(on(&detail, Track::Mic), [OWN]);
    let spans: Vec<&Gap> = detail
        .gaps
        .iter()
        .filter(|g| g.reason == GapReason::Paused)
        .collect();
    assert_eq!(
        spans.iter().map(|g| g.track).collect::<Vec<_>>(),
        [Track::Mic, Track::System],
        "one paused gap for each track"
    );
    let (start, end) = (spans[1].start_s, spans[1].end_s);
    assert_eq!(
        spans[0].start_s, start,
        "both tracks start the span together"
    );
    assert!(
        (spans[0].end_s - end - 0.5).abs() < 0.011,
        "the mic gap ends 0.5 s after the system gap, at {:.2} s",
        spans[0].end_s
    );
    assert!(
        (5.0..=6.5).contains(&start),
        "the span asked for at 5.5 s starts at {start:.2} s"
    );
    assert!(
        (9.5..=10.9).contains(&end),
        "the span ended at 10.0 s ends at {end:.2} s"
    );
    for segment in &detail.segments {
        assert!(
            segment.end_s <= start || segment.start_s >= end,
            "{:?} ({:.2} to {:.2} s) overlaps the span ({start:.2} to {end:.2} s)",
            segment.text,
            segment.start_s,
            segment.end_s
        );
    }
}

/// One stretch of speech of a known voice, from `speakers.json` of `scripts/make-speaker-audio.py`.
#[derive(serde::Deserialize)]
struct Turn {
    speaker: String,
    start: f64,
    end: f64,
}

/// For each system segment, the voice that speaks for most of its time and the slot the core gave it.
fn voices<'a>(detail: &MeetingDetail, reference: &'a [Turn]) -> Vec<(&'a str, Option<u8>)> {
    detail
        .segments
        .iter()
        .filter(|s| s.track == Track::System)
        .map(|s| {
            let shared = |t: &&Turn| (s.end_s.min(t.end) - s.start_s.max(t.start)).max(0.0);
            let voice = reference
                .iter()
                .max_by(|a, b| shared(a).total_cmp(&shared(b)))
                .unwrap();
            (voice.speaker.as_str(), s.speaker)
        })
        .collect()
}

/// The slot that most segments of each voice have, and the number of segments with another slot or none.
fn slots(voices: &[(&str, Option<u8>)]) -> (std::collections::BTreeMap<String, u8>, usize) {
    let mut counts = std::collections::BTreeMap::<(&str, u8), usize>::new();
    for (voice, slot) in voices {
        if let Some(slot) = slot {
            *counts.entry((voice, *slot)).or_default() += 1;
        }
    }
    let mut slot_of = std::collections::BTreeMap::<String, u8>::new();
    for voice in ["priya", "george", "michael"] {
        let most = counts
            .iter()
            .filter(|((v, _), _)| *v == voice)
            .max_by_key(|(_, n)| **n);
        if let Some(((_, slot), _)) = most {
            slot_of.insert(voice.into(), *slot);
        }
    }
    let wrong = voices
        .iter()
        .filter(|(voice, slot)| slot_of.get(*voice).copied() != *slot)
        .count();
    (slot_of, wrong)
}

#[test]
#[ignore = "needs the built sidecar and the cached Parakeet Ultra, LocalVQE and Sortformer models"]
fn real_sidecar_labels_three_remote_voices_and_a_name_follows_its_voice_through_a_rebuild() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let sidecar = repo.join("native/BircherCapture/.build/release/bircher-capture");
    assert!(sidecar.exists(), "run scripts/build-sidecar.sh first");
    let work = tempfile::tempdir().unwrap();
    let audio = work.path().join("audio");
    let made = Command::new("python3")
        .arg(repo.join("scripts/make-speaker-audio.py"))
        .arg(&audio)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let reference: Vec<Turn> =
        serde_json::from_slice(&std::fs::read(audio.join("speakers.json")).unwrap()).unwrap();
    // The user says nothing: a mic file of silence, as long as the system file.
    let samples = std::fs::metadata(audio.join("system.pcm")).unwrap().len() as u32;
    let mut silence = Vec::from(*b"RIFF");
    silence.extend((36 + samples).to_le_bytes());
    silence.extend(b"WAVEfmt ");
    for field in [16u32, 0x0001_0001, 16_000, 32_000, 0x0010_0002] {
        silence.extend(field.to_le_bytes());
    }
    silence.extend(b"data");
    silence.extend(samples.to_le_bytes());
    silence.resize(silence.len() + samples as usize, 0);
    std::fs::write(audio.join("mic.wav"), silence).unwrap();

    let wrapper = work.path().join("capture.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec '{}' \"$@\" --replay-mic '{}' --replay-system '{}' --replay-speed 4\n",
            sidecar.display(),
            audio.join("mic.wav").display(),
            audio.join("system.wav").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let meetings = Meetings::open(
        work.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(CaptureCommand::at(wrapper)),
        Arc::new(Ignore),
    )
    .unwrap();
    let meeting = meetings.create("Three voices").unwrap();
    meetings
        .start_capture(&meeting.id, Some(RecordingMode::Recoverable))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while !on(&meetings.detail(&meeting.id).unwrap(), Track::System)
        .iter()
        .any(|text| text.starts_with("Great"))
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the last turn"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // The last turn starts. The stop commits the words that are still provisional.
    std::thread::sleep(Duration::from_secs(3));
    meetings.stop_capture(&meeting.id).unwrap();

    let live = meetings.detail(&meeting.id).unwrap();
    let live_voices = voices(&live, &reference);
    let (live_slots, live_wrong) = slots(&live_voices);
    println!("live: {live_voices:?}\nlive slots: {live_slots:?}, {live_wrong} wrong");
    assert_eq!(on(&live, Track::Mic), Vec::<&str>::new());
    let distinct: std::collections::BTreeSet<u8> = live_slots.values().copied().collect();
    assert_eq!((live_slots.len(), distinct.len()), (3, 3));
    assert!(live_voices.len() >= 22, "{} segments", live_voices.len());
    assert!(
        live_wrong <= 1,
        "{live_wrong} segments have the wrong speaker"
    );

    meetings
        .rename_speaker(&meeting.id, Track::System, live_slots["priya"], "Priya")
        .unwrap();
    meetings.rebuild_transcript(&meeting.id).unwrap();

    let rebuilt = meetings.detail(&meeting.id).unwrap();
    let rebuilt_voices = voices(&rebuilt, &reference);
    let (rebuilt_slots, rebuilt_wrong) = slots(&rebuilt_voices);
    println!(
        "rebuilt: {rebuilt_voices:?}\nrebuilt slots: {rebuilt_slots:?}, {rebuilt_wrong} wrong"
    );
    let revision = rebuilt.revision.clone().unwrap();
    assert_eq!(
        (revision.number, revision.source),
        (3, RevisionSource::Batch)
    );
    assert!(
        rebuilt_wrong <= 1,
        "{rebuilt_wrong} segments have the wrong speaker"
    );
    assert_eq!(
        rebuilt.participants,
        [Participant {
            track: Track::System,
            speaker: rebuilt_slots["priya"],
            name: "Priya".into()
        }]
    );
}
