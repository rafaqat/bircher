//! The search model from end to end: a recorded meeting, the job that gives each text its vector, a program
//! that stands in for llama-server, and the search that uses the vectors.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::llm::{Llm, LlmCommand};
use bircher_lib::meetings::{Meetings, NotesModel, SearchModel};
use bircher_lib::models::{Licence, ModelFile, ModelRevision, ModelSpec, ModelStore};
use serde_json::{json, Value};

#[derive(Default)]
struct Collect(Mutex<Vec<Job>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Job(job) = event {
            self.0.lock().unwrap().push(job);
        }
    }
}

impl Collect {
    /// The last report of each `embed` job of the meeting, oldest job first.
    fn embed_jobs(&self, meeting: &MeetingId) -> Vec<Job> {
        let mut jobs: Vec<Job> = vec![];
        for job in self.0.lock().unwrap().iter() {
            if job.kind != JobKind::Embed || job.meeting_id != *meeting {
                continue;
            }
            match jobs.iter_mut().find(|j| j.id == job.id) {
                Some(known) => *known = job.clone(),
                None => jobs.push(job.clone()),
            }
        }
        jobs
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct App {
    meetings: Meetings,
    sink: Arc<Collect>,
    /// The "file" of the search model: the plan of the fake llama-server.
    model: PathBuf,
    _dir: tempfile::TempDir,
}

fn spec(id: &str, bytes: u64) -> ModelSpec {
    ModelSpec {
        id: id.into(),
        name: id.into(),
        quantisation: "Q8".into(),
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
                bytes,
                sha256: String::new(),
            }],
        }],
    }
}

/// A data folder with no notes model. With `plan`, the search model is on the disk and the fake server
/// follows the plan. The server of the search model ends after `idle` with no call.
fn app(plan: Option<Value>, idle: Duration) -> App {
    app_with_notes_model(plan, None, idle)
}

/// As `app`. With `notes_plan`, the notes model is on the disk also.
fn app_with_notes_model(plan: Option<Value>, notes_plan: Option<Value>, idle: Duration) -> App {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let sink = Arc::new(Collect::default());
    let capture = CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))
        .with_env("FAKE_CAPTURE_SPEED", "20");
    let meetings = Meetings::open(
        dir.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(capture),
        sink.clone(),
    )
    .unwrap();
    let text = plan.as_ref().map(Value::to_string).unwrap_or_default();
    let model = dir.path().join("models/search-model/rev1/model.gguf");
    if plan.is_some() {
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, &text).unwrap();
    }
    let notes_text = notes_plan
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default();
    if notes_plan.is_some() {
        let notes_model = dir.path().join("models/notes-model/rev1/model.gguf");
        std::fs::create_dir_all(notes_model.parent().unwrap()).unwrap();
        std::fs::write(&notes_model, &notes_text).unwrap();
    }
    let store = |spec| {
        Arc::new(ModelStore::new(
            &dir.path().join("models"),
            spec,
            32 << 30,
            sink.clone(),
        ))
    };
    let fake = repo.join("src-tauri/tests/fixtures/fake-llama-server.mjs");
    meetings
        .start_workers(
            Llm::new(LlmCommand::at(fake)),
            NotesModel {
                models: store(spec("notes-model", notes_text.len().max(1) as u64)),
                chat_idle: Duration::ZERO,
            },
            Some(SearchModel {
                models: store(spec("search-model", text.len().max(1) as u64)),
                idle,
            }),
        )
        .unwrap();
    App {
        meetings,
        sink,
        model,
        _dir: dir,
    }
}

/// Starts the recording of the fixture meeting and waits for its last utterance.
fn start_recording(meetings: &Meetings) -> MeetingId {
    let meeting = meetings.create("Launch review").unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    wait_until("the last utterance", || {
        let detail = meetings.detail(&meeting.id).unwrap();
        detail
            .segments
            .iter()
            .any(|s| s.text.ends_with("on older Macs."))
    });
    meeting.id
}

/// Records the fixture meeting and waits until the search model has read it.
fn record_and_read(app: &App) -> MeetingId {
    let id = start_recording(&app.meetings);
    app.meetings.stop_capture(&id).unwrap();
    wait_until("the end of the embed job", || {
        app.sink
            .embed_jobs(&id)
            .last()
            .is_some_and(|job| job.state == JobState::Done)
    });
    id
}

/// The servers of the search model that run now.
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

fn ready(found: MeaningSearch) -> (Vec<SearchHit>, u32) {
    match found {
        MeaningSearch::Ready { hits, unread } => (hits, unread),
        other => panic!("the search is not ready: {other:?}"),
    }
}

fn text_of(hit: &SearchHit) -> String {
    hit.snippet.iter().map(|part| part.text.as_str()).collect()
}

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn the_search_model_reads_a_meeting_after_its_recording_and_the_search_finds_a_line_by_its_meaning()
{
    let app = app(Some(json!({})), MINUTE);
    let id = record_and_read(&app);
    let jobs = app.sink.embed_jobs(&id);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    // The title, the seven segments of the fixture, less the echoes.
    let read = jobs[0].progress.unwrap();
    assert_eq!(read.done, read.of);
    assert!(read.of >= 6, "{read:?}");
    // No other model needs the memory: the server stays for the next search.
    assert_eq!(servers(&app.model), 1);

    // No line has all three words. The words of the fake model put one line nearest.
    let query = "revised proposals deadline";
    assert!(app
        .meetings
        .search(query, 10)
        .unwrap()
        .iter()
        .all(|hit| hit.matched == Match::SomeWords));
    let (hits, unread) = ready(app.meetings.search_with_meaning(query, 10).unwrap());
    assert_eq!(unread, 0);
    assert!(hits.iter().all(|hit| hit.matched == Match::Meaning));
    assert_eq!(
        text_of(&hits[0]),
        "Can someone send the revised proposal by Friday?"
    );
    assert_eq!(
        (hits[0].kind, hits[0].meeting_id.clone()),
        (SearchKind::Segment, id.clone())
    );
    assert!(hits[0].reference.is_some() && hits[0].start_s.is_some());

    // A line with all the words comes first, once. The lines by meaning follow it.
    let (hits, _) = ready(
        app.meetings
            .search_with_meaning("revised proposal", 10)
            .unwrap(),
    );
    assert_eq!(hits[0].matched, Match::AllWords);
    assert_eq!(
        text_of(&hits[0]),
        "Can someone send the revised proposal by Friday?"
    );
    assert!(hits.len() > 1);
    assert!(hits[1..]
        .iter()
        .all(|hit| hit.matched == Match::Meaning && hit.reference != hits[0].reference));

    // A query with no word asks the model nothing.
    let asked = requests(&app.model);
    assert_eq!(
        ready(app.meetings.search_with_meaning(" ?! ", 10).unwrap()),
        (vec![], 0)
    );
    assert_eq!(requests(&app.model), asked);

    // A text that changes gets a new vector: the next search starts the job.
    app.meetings.rename(&id, "Pricing owners").unwrap();
    app.meetings.search("pricing", 10).unwrap();
    wait_until("the second embed job", || {
        let jobs = app.sink.embed_jobs(&id);
        jobs.len() == 2 && jobs[1].state == JobState::Done
    });
    let (hits, unread) = ready(
        app.meetings
            .search_with_meaning("owners of the pricing", 10)
            .unwrap(),
    );
    assert_eq!(unread, 0);
    assert!(
        hits.iter()
            .any(|hit| hit.kind == SearchKind::Title && text_of(hit) == "Pricing owners"),
        "{hits:?}"
    );
}

/// How many requests came to the fake servers of the search model.
fn requests(model: &Path) -> u32 {
    let file = PathBuf::from(format!("{}.requests", model.display()));
    std::fs::read_to_string(file).map_or(0, |n| n.parse().unwrap())
}

#[test]
fn a_recording_ends_the_server_of_the_search_model_and_the_search_says_so() {
    let app = app(Some(json!({})), MINUTE);
    let first = record_and_read(&app);
    ready(app.meetings.search_with_meaning("pricing", 10).unwrap());
    assert_eq!(servers(&app.model), 1);

    let second = app.meetings.create("Second").unwrap().id;
    app.meetings.start_capture(&second, None).unwrap();
    wait_until("the end of the server", || servers(&app.model) == 0);
    assert_eq!(
        app.meetings.search_with_meaning("pricing", 10).unwrap(),
        MeaningSearch::Recording
    );
    // The search by words works, and it starts no job for the meeting that records.
    assert!(!app.meetings.search("pricing", 10).unwrap().is_empty());
    assert_eq!(app.sink.embed_jobs(&second), []);
    assert_eq!(servers(&app.model), 0);

    app.meetings.stop_capture(&second).unwrap();
    wait_until("the embed job of the second meeting", || {
        app.sink
            .embed_jobs(&second)
            .last()
            .is_some_and(|job| job.state == JobState::Done)
    });
    let (hits, unread) = ready(app.meetings.search_with_meaning("pricing", 10).unwrap());
    assert_eq!(unread, 0);
    assert!(hits.iter().any(|hit| hit.meeting_id == first));
}

#[test]
fn without_the_search_model_the_search_by_words_works_and_no_job_starts() {
    let app = app(None, MINUTE);
    let id = start_recording(&app.meetings);
    app.meetings.stop_capture(&id).unwrap();
    assert_eq!(
        app.meetings.search_with_meaning("pricing", 10).unwrap(),
        MeaningSearch::NoModel
    );
    // One line of the fixture meeting has this word.
    let hits = app.meetings.search("blocker", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].matched, Match::AllWords);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.sink.embed_jobs(&id), []);
}

#[test]
fn the_server_of_the_search_model_ends_before_the_notes_model_starts() {
    // The notes model answers with no note, so its job fails. The job started.
    let notes_plan = json!({ "reply": { "choices": [] } });
    let app = app_with_notes_model(Some(json!({})), Some(notes_plan), MINUTE);
    let id = record_and_read(&app);
    wait_until("the end of the job for the enhanced note", || {
        let job = app.meetings.detail(&id).unwrap().enhance_job;
        job.is_some_and(|job| matches!(job.state, JobState::Done | JobState::Failed))
    });
    assert_eq!(servers(&app.model), 0);
    // The vectors stay, and the next search starts the server again.
    let (hits, unread) = ready(app.meetings.search_with_meaning("pricing", 10).unwrap());
    assert_eq!(unread, 0);
    assert!(!hits.is_empty());
    assert_eq!(servers(&app.model), 1);
}

#[test]
fn the_search_model_does_not_start_while_the_notes_model_answers_a_question() {
    let notes_plan = json!({
        "reply": { "choices": [{
            "message": { "content": json!({ "statements": [] }).to_string() },
            "finish_reason": "stop",
        }] },
    });
    let app = app_with_notes_model(Some(json!({})), Some(notes_plan), MINUTE);
    let id = record_and_read(&app);
    let notes_model = app
        .model
        .to_str()
        .unwrap()
        .replace("search-model", "notes-model");
    // The enhanced note of the recording uses the notes model first.
    wait_until("the end of the job for the enhanced note", || {
        let job = app.meetings.detail(&id).unwrap().enhance_job;
        job.is_none_or(|job| matches!(job.state, JobState::Done | JobState::Failed))
    });
    wait_until("the end of the embed jobs", || {
        let jobs = app.sink.embed_jobs(&id);
        jobs.iter().all(|job| job.state == JobState::Done)
            && app.meetings.search_with_meaning("pricing", 10).unwrap()
                == app.meetings.search_with_meaning("pricing", 10).unwrap()
    });
    let before = requests(Path::new(&notes_model));
    let jobs_before = app.sink.embed_jobs(&id).len();
    // The notes model keeps its answer to the question until this file is gone. A look at the servers after
    // the answer would find the server of the job, which is correct then.
    let hold = PathBuf::from(format!("{notes_model}.hold"));
    std::fs::write(&hold, "").unwrap();

    // A new title is a text with no vector: the question puts an `embed` job in the queue.
    app.meetings.rename(&id, "Pricing review").unwrap();
    let scope = ChatScope::Meeting { id: id.clone() };
    std::thread::scope(|threads| {
        let asked = threads.spawn(|| app.meetings.ask(&scope, "Who owns pricing?"));
        wait_until("the request to the notes model", || {
            requests(Path::new(&notes_model)) == before + 1
        });
        // Time for the job to start its server, if it does not wait for the chat.
        std::thread::sleep(Duration::from_millis(400));
        let (running, answered) = (servers(&app.model), asked.is_finished());
        // Before the checks: a check that fails must not leave the question without its answer.
        std::fs::remove_file(&hold).unwrap();
        assert!(
            !answered,
            "the question ended before the notes model answered"
        );
        // The chat ended the server of the search model, and the job did not start it again.
        assert_eq!(running, 0);
        assert!(matches!(
            asked.join().unwrap().unwrap(),
            ChatAnswer::NoAnswer { .. }
        ));
    });
    // After the answer, the job reads the new title.
    wait_until("the embed job for the new title", || {
        let jobs = app.sink.embed_jobs(&id);
        jobs.len() > jobs_before && jobs.last().is_some_and(|job| job.state == JobState::Done)
    });
}

#[test]
fn the_server_of_the_search_model_ends_when_no_search_uses_it() {
    let app = app(Some(json!({})), Duration::from_millis(400));
    record_and_read(&app);
    ready(app.meetings.search_with_meaning("pricing", 10).unwrap());
    wait_until("the end of the idle server", || servers(&app.model) == 0);
    // The next search starts it again.
    let (hits, _) = ready(app.meetings.search_with_meaning("pricing", 10).unwrap());
    assert!(!hits.is_empty());
    wait_until("the end of the idle server", || servers(&app.model) == 0);
}

#[test]
fn a_search_model_that_does_not_start_fails_one_job_and_not_one_job_for_each_search() {
    let app = app(Some(json!({ "exit": 1, "stderr": "no memory" })), MINUTE);
    let id = start_recording(&app.meetings);
    app.meetings.stop_capture(&id).unwrap();
    wait_until("the end of the embed job", || {
        app.sink
            .embed_jobs(&id)
            .last()
            .is_some_and(|job| job.state == JobState::Failed)
    });
    let reason = app.sink.embed_jobs(&id)[0].error.clone().unwrap();
    assert!(reason.contains("no memory"), "{reason}");

    for _ in 0..3 {
        assert_eq!(app.meetings.search("blocker", 10).unwrap().len(), 1);
    }
    let error = app
        .meetings
        .search_with_meaning("pricing", 10)
        .unwrap_err()
        .to_string();
    assert!(error.contains("no memory"), "{error}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.sink.embed_jobs(&id).len(), 1);
}
