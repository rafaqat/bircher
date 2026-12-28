//! A meeting that needs more than one request to the language model: the parts of the job, what a delete or
//! a recording in the middle does, and (ignored, with the real model) a two-hour meeting within the memory
//! budget.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::domain::*;
use bircher_lib::enhance::Enhancer;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::jobs::{JobHandler, Jobs};
use bircher_lib::llm::{Llm, LlmCommand};
use bircher_lib::models::{
    installed_memory_bytes, models_dir, Licence, ModelFile, ModelRevision, ModelSpec, ModelStore,
};
use bircher_lib::scheduler::Scheduler;
use bircher_lib::store::Store;
use serde_json::{json, Value};

/// Each job event, with the time of the event.
#[derive(Default)]
struct Collect(Mutex<Vec<(Instant, Job)>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Job(job) = event {
            self.0.lock().unwrap().push((Instant::now(), job));
        }
    }
}

impl Collect {
    /// The state and the progress of each event of the job.
    fn of(&self, job: JobId) -> Vec<(JobState, Option<(u32, u32)>)> {
        let events = self.0.lock().unwrap();
        events
            .iter()
            .filter(|(_, event)| event.id == job)
            .map(|(_, event)| (event.state, event.progress.map(|p| (p.done, p.of))))
            .collect()
    }
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One spoken line: who said it (`You` is the microphone), and the text.
type Spoken = (String, String);

/// Stores a stopped meeting whose transcript has one segment for each line: `<id>_1`, `<id>_2`, and so on. A
/// speaker of the meeting audio keeps their name.
fn meeting(store: &Mutex<Store>, id: &str, lines: &[Spoken]) -> MeetingId {
    let mut store = store.lock().unwrap();
    let id = MeetingId(id.into());
    store
        .insert_meeting(&Meeting {
            id: id.clone(),
            title: "Long meeting".into(),
            created_at_ms: 1,
            started_at_ms: Some(1),
            ended_at_ms: Some(2),
            timezone: "UTC".into(),
            state: MeetingState::Stopped,
            audio_dir: String::new(),
            recording_mode: None,
            audio: MeetingAudio::None,
            capture_scope: None,
            program_access: false,
        })
        .unwrap();
    let revision = store
        .insert_revision(&id, RevisionSource::Live, None, 1)
        .unwrap();
    let mut names: Vec<&str> = vec![];
    let mut clock = 0.0;
    let segments: Vec<Segment> = lines
        .iter()
        .enumerate()
        .map(|(i, (who, text))| {
            let (track, speaker) = if who == "You" {
                (Track::Mic, None)
            } else {
                let slot = names.iter().position(|n| n == who).unwrap_or_else(|| {
                    names.push(who);
                    names.len() - 1
                });
                (Track::System, Some(slot as u8))
            };
            // 150 words in a minute, and a short pause before the next speaker.
            let start_s = clock;
            clock += text.split_whitespace().count() as f64 / 2.5 + 0.6;
            Segment {
                id: SegmentId(format!("{id}_{}", i + 1)),
                track,
                start_s,
                end_s: clock - 0.6,
                text: text.clone(),
                words: vec![],
                speaker,
                closed: true,
            }
        })
        .collect();
    store.upsert_segments(revision, &segments).unwrap();
    let participants: Vec<Participant> = names
        .iter()
        .enumerate()
        .map(|(slot, name)| Participant {
            track: Track::System,
            speaker: slot as u8,
            name: name.to_string(),
        })
        .collect();
    store.set_participants(revision, &participants).unwrap();
    id
}

struct App {
    store: Arc<Mutex<Store>>,
    jobs: Jobs,
    scheduler: Arc<Scheduler>,
    sink: Arc<Collect>,
    /// The "model file": the plan of the fake llama-server.
    model: PathBuf,
    _dir: tempfile::TempDir,
}

/// A store in memory and a worker for enhanced notes with the fake model server.
fn app(plan: Value) -> App {
    let dir = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect::default());
    let text = plan.to_string();
    let spec = ModelSpec {
        id: "test-model".into(),
        name: "Test model".into(),
        quantisation: "Q4".into(),
        source: "test".into(),
        licence: Licence {
            name: "none".into(),
            url: "https://example.invalid".into(),
        },
        min_memory_bytes: 0,
        revisions: vec![ModelRevision {
            revision: "rev1".into(),
            files: vec![ModelFile {
                name: "model.gguf".into(),
                url: "https://example.invalid/model.gguf".into(),
                bytes: text.len() as u64,
                sha256: String::new(),
            }],
        }],
    };
    let model = dir.path().join("models/test-model/rev1/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, text).unwrap();
    let models = Arc::new(ModelStore::new(
        &dir.path().join("models"),
        spec,
        32 << 30,
        sink.clone(),
    ));
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-llama-server.mjs");
    let (store, jobs, scheduler) = worker(Llm::new(LlmCommand::at(fake)), models, sink.clone());
    App {
        store,
        jobs,
        scheduler,
        sink,
        model,
        _dir: dir,
    }
}

fn worker(
    llm: Llm,
    models: Arc<ModelStore>,
    sink: Arc<Collect>,
) -> (Arc<Mutex<Store>>, Jobs, Arc<Scheduler>) {
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let handler: Arc<dyn JobHandler> = Arc::new(Enhancer {
        store: store.clone(),
        llm,
        models,
    });
    let scheduler = Arc::new(Scheduler::default());
    let jobs = Jobs::start(
        store.clone(),
        HashMap::from([(JobKind::Enhance, handler)]),
        sink,
        scheduler.clone(),
    )
    .unwrap();
    (store, jobs, scheduler)
}

/// 300 lines: three requests of 120 lines that share 20 lines.
fn three_hundred_lines() -> Vec<Spoken> {
    (1..=300)
        .map(|n| {
            let who = if n % 2 == 0 { "You" } else { "Maya" };
            (
                who.to_string(),
                format!("Point {n}: we ship the capture work first."),
            )
        })
        .collect()
}

/// The fake model answers each request with one decision from line 1 of that request.
fn one_decision() -> Value {
    let facts = json!({ "facts": [
        { "evidence": [{ "line": 1, "quote": "we ship the capture work" }],
          "kind": "decision", "text": "Ship the capture work first.", "owner": null, "due": null },
    ] });
    json!({
        "reply": {
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": facts.to_string() },
            }],
            "usage": { "prompt_tokens": 200, "completion_tokens": 100 },
        }
    })
}

fn requests(model: &Path) -> u32 {
    let file = PathBuf::from(format!("{}.requests", model.display()));
    std::fs::read_to_string(file).map_or(0, |n| n.parse().unwrap())
}

#[test]
fn a_long_meeting_reports_each_part_and_its_note_cites_the_lines_of_each_part() {
    let app = app(one_decision());
    let id = meeting(&app.store, "long", &three_hundred_lines());

    let job = app.jobs.enqueue(&id, JobKind::Enhance).unwrap();
    wait_until("the end of the job", Duration::from_secs(20), || {
        app.jobs.list(&id).unwrap()[0].state != JobState::Queued
            && app.jobs.list(&id).unwrap()[0].state != JobState::Running
    });

    use JobState::{Done, Queued, Running};
    assert_eq!(
        app.sink.of(job.id),
        [
            (Queued, None),
            (Running, None),
            (Running, Some((0, 3))),
            (Running, Some((1, 3))),
            (Running, Some((2, 3))),
            (Running, Some((3, 3))),
            (Done, Some((3, 3))),
        ]
    );
    let store = app.store.lock().unwrap();
    assert_eq!(
        store.job(job.id).unwrap().progress,
        Some(JobProgress { done: 3, of: 3 })
    );
    let steps: Vec<String> = store
        .inference_runs(job.id)
        .unwrap()
        .into_iter()
        .map(|run| run.step)
        .collect();
    assert_eq!(steps, ["facts-0", "facts-1", "facts-2"]);
    assert_eq!(requests(&app.model), 3);

    // Line 1 of the three requests is line 1, 101 and 201 of the meeting.
    let note = store.latest_generated_note(&id).unwrap().unwrap();
    let cited: Vec<(String, String)> = note
        .citations
        .iter()
        .map(|c| match &c.passage {
            Passage::Segment {
                segment_id, text, ..
            } => (segment_id.0.clone(), text.clone()),
            Passage::Note { .. } => panic!("no typed note in this meeting"),
        })
        .collect();
    assert_eq!(
        cited,
        [
            (
                "long_1".to_string(),
                "Point 1: we ship the capture work first.".to_string()
            ),
            (
                "long_101".to_string(),
                "Point 101: we ship the capture work first.".to_string()
            ),
            (
                "long_201".to_string(),
                "Point 201: we ship the capture work first.".to_string()
            ),
        ]
    );
}

#[test]
fn a_meeting_deleted_in_the_middle_of_a_long_job_gets_no_more_requests() {
    let mut plan = one_decision();
    plan["replyMs"] = json!(300);
    let app = app(plan);
    let id = meeting(&app.store, "long", &three_hundred_lines());
    let short = [(
        "Maya".to_string(),
        "Point 1: we ship the capture work first.".to_string(),
    )];
    let other = meeting(&app.store, "short", &short);

    let job = app.jobs.enqueue(&id, JobKind::Enhance).unwrap();
    wait_until("the first part", Duration::from_secs(20), || {
        app.sink
            .of(job.id)
            .contains(&(JobState::Running, Some((1, 3))))
    });
    app.store.lock().unwrap().delete_meeting(&id).unwrap();

    // The request that ran at the delete ends. Then the worker goes on with the next job.
    let next = app.jobs.enqueue(&other, JobKind::Enhance).unwrap();
    wait_until("the next job", Duration::from_secs(20), || {
        let state = app.jobs.list(&other).unwrap()[0].state;
        state == JobState::Done || state == JobState::Failed
    });
    assert_eq!(app.jobs.list(&other).unwrap()[0].error, None);
    // Two requests for the deleted meeting at most, and one for the other meeting.
    let count = requests(&app.model);
    assert!((2..=3).contains(&count), "{count} requests");
    let store = app.store.lock().unwrap();
    assert_eq!(store.inference_runs(job.id).unwrap(), vec![]);
    assert!(store.latest_generated_note(&other).unwrap().is_some());
    assert_eq!(
        app.sink.of(next.id).last(),
        Some(&(JobState::Done, Some((1, 1))))
    );
    let last = *app.sink.of(job.id).last().unwrap();
    assert!(
        matches!(last, (JobState::Running, Some((1 | 2, 3)))),
        "{last:?}"
    );
}

/// The processes that have the path of this model file in their command line: the servers of one test.
fn servers(model: &Path) -> usize {
    let out = std::process::Command::new("/bin/ps")
        .args(["-axo", "command="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let model = model.to_str().unwrap();
    text.lines()
        .filter(|line| line.contains(model) && line.contains("fake-llama-server.mjs"))
        // The shell that starts the server has the same arguments.
        .filter(|line| !line.starts_with("/bin/sh"))
        .count()
}

#[test]
fn a_recording_in_the_middle_of_a_job_ends_the_model_server_and_the_job_continues_after_it() {
    let app = app(one_decision());
    let id = meeting(&app.store, "long", &three_hundred_lines());
    let state = || app.jobs.list(&id).unwrap()[0].clone();
    // The model keeps its answer for part 2 until this file is gone: the recording starts in the middle of
    // that request, and not after it.
    let hold = PathBuf::from(format!("{}.hold", app.model.display()));
    std::fs::write(&hold, "2").unwrap();

    let job = app.jobs.enqueue(&id, JobKind::Enhance).unwrap();
    wait_until("the request for part 2", Duration::from_secs(20), || {
        let first_part = (JobState::Running, Some((1, 3)));
        app.sink.of(job.id).contains(&first_part) && requests(&app.model) == 2
    });
    assert_eq!(servers(&app.model), 1);

    // A recording starts while the model works on part 2.
    let speech = app.scheduler.speech();
    wait_until("the job in the queue", Duration::from_secs(10), || {
        state().state == JobState::Queued
    });
    wait_until("the end of the server", Duration::from_secs(5), || {
        servers(&app.model) == 0
    });
    let stored = app
        .store
        .lock()
        .unwrap()
        .inference_runs(job.id)
        .unwrap()
        .len();
    let asked = requests(&app.model);
    assert!((1..=2).contains(&stored), "{stored} parts have an answer");
    assert!(
        asked <= stored as u32 + 1,
        "{asked} requests for {stored} answers"
    );

    // No work during the recording.
    std::thread::sleep(Duration::from_millis(1200));
    let waiting = state();
    assert_eq!(
        (
            waiting.state,
            waiting.attempts,
            waiting.progress,
            waiting.error
        ),
        (JobState::Queued, 0, None, None)
    );
    assert_eq!(servers(&app.model), 0);
    assert_eq!(requests(&app.model), asked);

    // After the recording the job asks only for the parts that have no answer.
    std::fs::remove_file(&hold).unwrap();
    drop(speech);
    wait_until("the end of the job", Duration::from_secs(20), || {
        state().state == JobState::Done || state().state == JobState::Failed
    });
    let done = state();
    assert_eq!(
        (done.state, done.attempts, done.progress, done.error),
        (
            JobState::Done,
            1,
            Some(JobProgress { done: 3, of: 3 }),
            None
        )
    );
    assert_eq!(requests(&app.model), asked + 3 - stored as u32);
    let events = app.sink.of(job.id);
    let queued_again = events
        .iter()
        .rposition(|e| *e == (JobState::Queued, None))
        .unwrap();
    assert!(queued_again > 0, "{events:?}");
    assert_eq!(
        events[queued_again + 1..],
        [
            (JobState::Running, None),
            (JobState::Running, Some((0, 3))),
            (JobState::Running, Some((1, 3))),
            (JobState::Running, Some((2, 3))),
            (JobState::Running, Some((3, 3))),
            (JobState::Done, Some((3, 3))),
        ]
    );
    let store = app.store.lock().unwrap();
    let note = store.latest_generated_note(&id).unwrap().unwrap();
    assert_eq!(note.citations.len(), 3);
    wait_until(
        "the end of the last server",
        Duration::from_secs(10),
        || servers(&app.model) == 0,
    );
}

#[test]
fn a_job_stays_in_the_queue_while_a_recording_runs() {
    let app = app(one_decision());
    let id = meeting(&app.store, "long", &three_hundred_lines());
    let speech = app.scheduler.speech();

    let job = app.jobs.enqueue(&id, JobKind::Enhance).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(app.sink.of(job.id), [(JobState::Queued, None)]);
    assert_eq!(requests(&app.model), 0);
    assert_eq!(servers(&app.model), 0);

    drop(speech);
    wait_until("the end of the job", Duration::from_secs(20), || {
        app.jobs.list(&id).unwrap()[0].state == JobState::Done
    });
    assert_eq!(requests(&app.model), 3);
}

/// The lines of the labelled meetings in `fixtures/facts`, one meeting after the other, again and again,
/// until the meeting is `seconds` long.
fn synthetic_meeting(seconds: f64) -> Vec<Spoken> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/facts");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "txt"))
        .filter(|path| !path.ends_with("long-all-hands.txt"))
        .collect();
    files.sort();
    let spoken: Vec<Spoken> = files
        .iter()
        .flat_map(|file| {
            let text = std::fs::read_to_string(file).unwrap();
            let (body, _) = text.split_once("== gold\n").unwrap();
            body.lines()
                .skip(1)
                .filter_map(|raw| {
                    let line = match raw.strip_prefix('{') {
                        Some(marked) => marked.split_once("} ").unwrap().1,
                        None => raw,
                    };
                    let (who, text) = line.split_once(": ")?;
                    (who != "note").then(|| (who.to_string(), text.to_string()))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let mut clock = 0.0;
    spoken
        .into_iter()
        .cycle()
        .take_while(|(_, text)| {
            let before = clock;
            clock += text.split_whitespace().count() as f64 / 2.5 + 0.6;
            before < seconds
        })
        .collect()
}

/// What the machine did while one part ran.
#[derive(Debug, PartialEq)]
struct PartMeasure {
    part: u32,
    took: Duration,
    /// The most memory of the model server, in bytes.
    memory: u64,
    /// The highest heat state: 0 nominal, 1 fair, 2 serious, 3 critical. macOS makes the processor slower
    /// from "serious".
    heat: Option<u8>,
    /// The charge at the end of the part, in percent.
    battery: Option<u8>,
}

/// One reading of the machine.
#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Instant,
    memory: u64,
    heat: Option<u8>,
    battery: Option<u8>,
}

/// The measures of each part. `ends` holds each report of the job (the parts done, the time). A part runs
/// from the report before its own to its own; a report that adds no part (the last state of the job) measures
/// nothing.
fn part_measures(ends: &[(u32, Instant)], samples: &[Sample]) -> Vec<PartMeasure> {
    ends.windows(2)
        .filter(|pair| pair[1].0 > pair[0].0)
        .map(|pair| {
            let during = || {
                samples
                    .iter()
                    .filter(|s| s.at >= pair[0].1 && s.at <= pair[1].1)
            };
            PartMeasure {
                part: pair[1].0,
                took: pair[1].1 - pair[0].1,
                memory: during().map(|s| s.memory).max().unwrap_or(0),
                heat: during().filter_map(|s| s.heat).max(),
                battery: during().filter_map(|s| s.battery).next_back(),
            }
        })
        .collect()
}

/// The heat state that macOS reports for this Mac.
fn heat_state() -> Option<u8> {
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e"])
        .arg(r#"ObjC.import("Foundation"); $.NSProcessInfo.processInfo.thermalState"#)
        .output()
        .ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

const HEAT_NAMES: [&str; 4] = ["nominal", "fair", "serious", "critical"];

/// The charge in percent, and whether the Mac runs on its battery, from the text of `pmset -g batt`.
fn battery_of(pmset: &str) -> Option<(u8, bool)> {
    let before_percent = pmset.split('%').next().filter(|_| pmset.contains('%'))?;
    let digits = before_percent
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()?;
    Some((digits.parse().ok()?, pmset.contains("'Battery Power'")))
}

fn battery() -> Option<(u8, bool)> {
    let out = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .ok()?;
    battery_of(&String::from_utf8(out.stdout).ok()?)
}

#[test]
fn the_battery_text_of_macos_gives_the_charge_and_the_power_source() {
    let on_battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=22216803)\t53%; discharging; 2:25 remaining present: true\n";
    assert_eq!(battery_of(on_battery), Some((53, true)));
    let on_mains = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=22216803)\t100%; charged; 0:00 remaining present: true\n";
    assert_eq!(battery_of(on_mains), Some((100, false)));
    // A Mac with no battery.
    assert_eq!(battery_of("Now drawing from 'AC Power'\n"), None);
}

#[test]
fn the_last_state_of_a_job_is_not_a_part_in_the_memory_table() {
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    // Two parts, then the report of the state Done 1 s after part 2, when the server is gone.
    let ends = [(0, at(0)), (1, at(100)), (2, at(250)), (2, at(251))];
    let sample = |seconds, memory, heat, battery| Sample {
        at: at(seconds),
        memory,
        heat,
        battery,
    };
    let samples = [
        sample(50, 8_000, Some(0), Some(53)),
        sample(150, 8_200, Some(2), Some(52)),
        sample(200, 8_100, Some(1), Some(51)),
        sample(251, 100, None, None),
    ];
    assert_eq!(
        part_measures(&ends, &samples),
        vec![
            PartMeasure {
                part: 1,
                took: Duration::from_secs(100),
                memory: 8_000,
                heat: Some(0),
                battery: Some(53),
            },
            PartMeasure {
                part: 2,
                took: Duration::from_secs(150),
                memory: 8_200,
                heat: Some(2),
                battery: Some(51),
            },
        ]
    );
}

/// The memory that `ps` reports for the model server that this process started, in bytes. 0 when no
/// server runs.
fn server_memory() -> u64 {
    let out = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,rss=,command="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<(u32, u32, u64, &str)> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let rss = fields.next()?.parse().ok()?;
            Some((pid, ppid, rss, line))
        })
        .collect();
    let parent: HashMap<u32, u32> = rows.iter().map(|(pid, ppid, _, _)| (*pid, *ppid)).collect();
    let mine = |mut pid: u32| {
        while let Some(up) = parent.get(&pid) {
            if *up == std::process::id() {
                return true;
            }
            pid = *up;
        }
        false
    };
    rows.iter()
        .filter(|(pid, _, _, line)| line.contains("llama-server") && mine(*pid))
        .map(|(_, _, rss, _)| rss * 1024)
        .max()
        .unwrap_or(0)
}

/// A worker with the real model server and the notes model of this Mac.
fn real_worker(sink: Arc<Collect>) -> (Arc<Mutex<Store>>, Jobs, Arc<Scheduler>) {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    assert!(program.exists(), "run scripts/fetch-llama.sh first");
    let models = Arc::new(ModelStore::new(
        &models_dir().unwrap(),
        ModelSpec::gemma_4_12b(),
        installed_memory_bytes(),
        sink.clone(),
    ));
    assert!(models.usable().is_some(), "download the notes model first");
    worker(Llm::new(LlmCommand::at(program)), models, sink)
}

/// Needs the notes model on this Mac and `scripts/fetch-llama.sh`. About 10 minutes:
/// `cargo test --test long_meeting a_recording_ends_the_real -- --ignored --nocapture`
#[test]
#[ignore = "runs the real model for about 10 minutes"]
fn a_recording_ends_the_real_model_server_and_its_memory_in_seconds() {
    let lines: Vec<Spoken> = synthetic_meeting(1200.0);
    let sink = Arc::new(Collect::default());
    let (store, jobs, scheduler) = real_worker(sink.clone());
    let id = meeting(&store, "interrupted", &lines);
    let state = || jobs.list(&id).unwrap()[0].clone();
    let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;

    let job = jobs.enqueue(&id, JobKind::Enhance).unwrap();
    wait_until("the model in memory", Duration::from_secs(300), || {
        server_memory() > 4 << 30
    });
    // The model writes the answer of part 1 now.
    std::thread::sleep(Duration::from_secs(30));
    let held = server_memory();
    assert_eq!(state().state, JobState::Running);

    let began = Instant::now();
    let speech = scheduler.speech();
    wait_until("the end of the server", Duration::from_secs(10), || {
        server_memory() == 0
    });
    let server_gone = began.elapsed();
    wait_until("the job in the queue", Duration::from_secs(10), || {
        state().state == JobState::Queued
    });
    println!(
        "the server held {:.2} GiB; it was gone {} ms after the start of the recording; the job was in the queue after {} ms",
        gib(held),
        server_gone.as_millis(),
        began.elapsed().as_millis()
    );
    assert!(server_gone <= Duration::from_secs(5), "{server_gone:?}");

    // During the recording: no server and no work.
    std::thread::sleep(Duration::from_secs(10));
    assert_eq!(server_memory(), 0);
    assert_eq!((state().state, state().attempts), (JobState::Queued, 0));

    // After the recording the job has the model again and finishes part 1.
    drop(speech);
    let again = Instant::now();
    wait_until("the first part", Duration::from_secs(1800), || {
        state().progress.is_some_and(|p| p.done >= 1) || state().state == JobState::Failed
    });
    let after = state();
    assert_eq!(
        (after.state, after.attempts, after.error),
        (JobState::Running, 1, None)
    );
    println!(
        "part 1 of {} had its answer {:.0} s after the end of the recording; the server holds {:.2} GiB",
        after.progress.unwrap().of,
        again.elapsed().as_secs_f64(),
        gib(server_memory())
    );
    // The test needs no more parts: the worker stops when the meeting is gone.
    store.lock().unwrap().delete_meeting(&id).unwrap();
    wait_until(
        "the end of the worker's server",
        Duration::from_secs(900),
        || server_memory() == 0,
    );
    assert!(sink.of(job.id).contains(&(JobState::Queued, None)));
}

/// The worker process may hold this much. The model needs a Mac with 16 GB: this leaves 7 GB for macOS, the
/// app and the speech models.
const WORKER_BUDGET_BYTES: u64 = 9 << 30;

/// Needs the notes model on this Mac and `scripts/fetch-llama.sh`. About 75 minutes:
/// `cargo test --test long_meeting a_two_hour -- --ignored --nocapture`
/// Give the name of the test: the two ignored tests of this file must not run at the same time.
/// `BIRCHER_LONG_MEETING_MINUTES=30` gives a shorter meeting. On battery power the test needs a charge of
/// 1 % for each 2 minutes of the meeting and 20 % more: a meeting of 30 minutes used 11 % of the battery.
#[test]
#[ignore = "runs the real model for about 75 minutes"]
fn a_two_hour_meeting_gets_its_note_within_the_memory_budget() {
    let minutes: f64 =
        std::env::var("BIRCHER_LONG_MEETING_MINUTES").map_or(120.0, |value| value.parse().unwrap());
    if let Some((charge, true)) = battery() {
        let needed = minutes / 2.0 + 20.0;
        assert!(
            charge as f64 >= needed,
            "the battery has {charge} %: a meeting of {minutes} minutes needs {needed} %, or mains power"
        );
    }
    let lines = synthetic_meeting(minutes * 60.0);
    let words: usize = lines
        .iter()
        .map(|(_, t)| t.split_whitespace().count())
        .sum();
    let sink = Arc::new(Collect::default());
    let (store, jobs, _) = real_worker(sink.clone());
    let id = meeting(&store, "two-hours", &lines);

    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut samples: Vec<Sample> = vec![];
            while !done.load(Ordering::SeqCst) {
                // The memory each 2 s. The heat and the battery change slowly: each 30 s.
                let slow = samples.len().is_multiple_of(15);
                samples.push(Sample {
                    at: Instant::now(),
                    memory: server_memory(),
                    heat: slow.then(heat_state).flatten(),
                    battery: slow.then(battery).flatten().map(|(percent, _)| percent),
                });
                std::thread::sleep(Duration::from_secs(2));
            }
            samples
        })
    };
    let began = Instant::now();
    let power_before = battery();
    let job = jobs.enqueue(&id, JobKind::Enhance).unwrap();
    // A fault in the memory reading must show now, not after all parts.
    wait_until("the first part", Duration::from_secs(1800), || {
        sink.of(job.id)
            .iter()
            .any(|(_, p)| p.is_some_and(|(done, _)| done >= 1))
            || jobs.list(&id).unwrap()[0].state == JobState::Failed
    });
    assert!(
        server_memory() > 0,
        "`ps` shows no model server of this test"
    );
    wait_until("the end of the job", Duration::from_secs(3 * 3600), || {
        let state = jobs.list(&id).unwrap()[0].state;
        state == JobState::Done || state == JobState::Failed
    });
    let took = began.elapsed();
    done.store(true, Ordering::SeqCst);
    let samples = sampler.join().unwrap();

    let job = store.lock().unwrap().job(job.id).unwrap();
    assert_eq!(job.error, None);
    let parts = job.progress.unwrap();
    let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
    println!(
        "{} lines, {words} words, {} parts, {:.0} s",
        lines.len(),
        parts.of,
        took.as_secs_f64()
    );
    // The memory of the server while each part ran.
    let events = sink.0.lock().unwrap();
    let ends: Vec<(u32, Instant)> = events
        .iter()
        .filter_map(|(at, job)| job.progress.map(|p| (p.done, *at)))
        .collect();
    let measured = part_measures(&ends, &samples);
    // The answer of each part, to see how near it is to `facts::MAX_ANSWER_TOKENS`. The characters of the
    // answer for each second show a processor that heat made slower.
    let answers = store.lock().unwrap().inference_runs(job.id).unwrap();
    for m in &measured {
        let answer = answers
            .iter()
            .find(|run| run.step == format!("facts-{}", m.part - 1))
            .map_or(0, |run| run.output.len());
        println!(
            "  part {:>2}: {:>4.0} s, answer {answer:>5} characters ({:>4.1} a second), server {:.2} GiB, heat {}, battery {}",
            m.part,
            m.took.as_secs_f64(),
            answer as f64 / m.took.as_secs_f64(),
            gib(m.memory),
            m.heat.map_or("unknown", |h| HEAT_NAMES[h.min(3) as usize]),
            m.battery.map_or("unknown".to_string(), |b| format!("{b} %")),
        );
    }
    match (power_before, battery()) {
        (Some((before, true)), Some((after, true))) => println!(
            "battery: {before} % to {after} % in {:.0} minutes, on battery power",
            took.as_secs_f64() / 60.0
        ),
        (before, after) => println!(
            "battery: no result, the Mac was not on battery power for the whole run ({before:?}, {after:?})"
        ),
    }
    let hottest = samples.iter().filter_map(|s| s.heat).max();
    println!(
        "highest heat state: {}",
        hottest.map_or("unknown", |h| HEAT_NAMES[h.min(3) as usize])
    );
    let peaks: Vec<u64> = measured.iter().map(|m| m.memory).collect();
    assert_eq!(peaks.len(), parts.of as usize, "one measurement a part");
    let peak = samples.iter().map(|s| s.memory).max().unwrap();
    println!(
        "server peak {:.2} GiB, budget {:.2} GiB",
        gib(peak),
        gib(WORKER_BUDGET_BYTES)
    );
    assert_eq!(parts.done, parts.of);
    assert!(parts.of as f64 >= minutes / 15.0, "{} parts", parts.of);
    assert!(peak > 0, "no memory sample of the server");
    assert!(peak <= WORKER_BUDGET_BYTES);
    // The memory does not grow with the length of the meeting.
    let (first, last) = (peaks[1], *peaks.last().unwrap());
    assert!(
        last <= first + (512 << 20),
        "part 2 {first} bytes, last part {last} bytes"
    );

    let store = store.lock().unwrap();
    let note = store.latest_generated_note(&id).unwrap().unwrap();
    let blocks = note.revision.blocks.len();
    let cited: std::collections::BTreeSet<&str> = note
        .citations
        .iter()
        .filter_map(|c| match &c.passage {
            Passage::Segment { segment_id, .. } => Some(segment_id.0.as_str()),
            Passage::Note { .. } => None,
        })
        .collect();
    println!(
        "note: {blocks} blocks, {} sources, {} different segments",
        note.citations.len(),
        cited.len()
    );
    // Each quarter of the meeting has facts in the note.
    for quarter in 0..4 {
        let from = lines.len() * quarter / 4;
        let to = lines.len() * (quarter + 1) / 4;
        let count = cited
            .iter()
            .filter_map(|id| id.strip_prefix("two-hours_")?.parse::<usize>().ok())
            .filter(|n| (from + 1..=to).contains(n))
            .count();
        println!("  lines {} to {to}: {count} cited segments", from + 1);
        assert!(count >= 5, "quarter {quarter}: {count} cited segments");
    }
}
