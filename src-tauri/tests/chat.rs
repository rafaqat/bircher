//! The meeting chat. The first tests run `Meetings::ask` with a program that stands in for llama-server. The
//! last one, which is ignored, asks the real notes model the labelled questions in
//! `fixtures/chat/questions.tsv`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::chat;
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::llm::{Completion, Llm, LlmCommand};
use bircher_lib::meetings::{Meetings, NotesModel};
use bircher_lib::models::{Licence, ModelFile, ModelRevision, ModelSpec, ModelStore};
use bircher_lib::store::Store;
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct App {
    meetings: Arc<Meetings>,
    /// The "file" of the notes model: the plan of the fake llama-server.
    model: PathBuf,
    _dir: tempfile::TempDir,
}

/// What the fake model answers to each request: these statements.
fn reply(statements: Value) -> Value {
    json!({
        "reply": {
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": json!({ "statements": statements }).to_string() },
            }],
            "usage": { "prompt_tokens": 200, "completion_tokens": 100 },
        }
    })
}

/// A data folder with no search model, and no enhanced note at the end of a recording. With `plan`, the
/// notes model is on the disk and the fake server follows the plan.
fn app(plan: Option<Value>) -> App {
    app_that_keeps_the_model(plan, Duration::ZERO)
}

/// An app whose notes model stays in memory for `chat_idle` after a question.
fn app_that_keeps_the_model(plan: Option<Value>, chat_idle: Duration) -> App {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let sink = Arc::new(NoEvents);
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
    let spec = ModelSpec {
        id: "notes-model".into(),
        name: "Notes model".into(),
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
                bytes: text.len().max(1) as u64,
                sha256: String::new(),
            }],
        }],
    };
    let model = dir.path().join("models/notes-model/rev1/model.gguf");
    if plan.is_some() {
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, &text).unwrap();
    }
    let models = Arc::new(ModelStore::new(
        &dir.path().join("models"),
        spec,
        32 << 30,
        sink,
    ));
    let fake = repo.join("src-tauri/tests/fixtures/fake-llama-server.mjs");
    let notes = NotesModel { models, chat_idle };
    meetings
        .start_workers(Llm::new(LlmCommand::at(fake)), notes, None)
        .unwrap();
    let settings = Settings {
        auto_enhance: false,
        ..Settings::default()
    };
    meetings.set_settings(settings).unwrap();
    App {
        meetings: Arc::new(meetings),
        model,
        _dir: dir,
    }
}

/// Starts the recording of the fixture meeting and waits for its last utterance.
fn start_recording(meetings: &Meetings, title: &str) -> MeetingId {
    let meeting = meetings.create(title).unwrap();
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

fn record(meetings: &Meetings, title: &str) -> MeetingId {
    let id = start_recording(meetings, title);
    meetings.stop_capture(&id).unwrap();
    id
}

/// How many requests came to the fake servers of the notes model.
fn requests(model: &Path) -> u32 {
    let file = PathBuf::from(format!("{}.requests", model.display()));
    std::fs::read_to_string(file).map_or(0, |n| n.parse().unwrap())
}

/// The process ids of the fake servers that run with this model.
fn servers(model: &Path) -> Vec<u32> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,command="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let model = model.to_str().unwrap();
    text.lines()
        .filter_map(|line| line.trim_start().split_once(' '))
        .filter(|(_, command)| command.contains(model) && command.contains("fake-llama-server.mjs"))
        // The shell that starts the server has the same arguments.
        .filter(|(_, command)| !command.trim_start().starts_with("/bin/sh"))
        .map(|(pid, _)| pid.parse().unwrap())
        .collect()
}

/// The user text of the last request to the fake model.
fn last_request(model: &Path) -> String {
    let file = PathBuf::from(format!("{}.request.json", model.display()));
    let request: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    request["body"]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string()
}

fn one(id: &MeetingId) -> ChatScope {
    ChatScope::Meeting { id: id.clone() }
}

#[test]
fn an_answer_has_the_statements_that_quote_a_line_and_the_lines_that_they_cite() {
    // The fixture meeting, as the request numbers its lines:
    // [5] Them: I can draft it, but we have not decided who owns pricing.
    // [6] You: Let's leave pricing open and revisit it next week.
    let app = app(Some(reply(json!([
        { "evidence": [{ "line": 5, "quote": "we have not decided who owns pricing" }],
          "text": "Nobody owns pricing yet." },
        { "evidence": [{ "line": 6, "quote": "the owner of pricing is the sales team" }],
          "text": "Sales owns pricing." },
    ]))));
    let id = record(&app.meetings, "Launch review");
    let answer = app.meetings.ask(&one(&id), "Who owns pricing?").unwrap();

    let ChatAnswer::Answered { statements, later } = answer else {
        panic!("no statements: {answer:?}");
    };
    // The second statement quotes words that no line has.
    assert_eq!(statements.len(), 1, "{statements:?}");
    assert_eq!(later, None);
    assert_eq!(statements[0].text, "Nobody owns pricing yet.");
    let line = &statements[0].lines[0];
    assert_eq!(
        (
            line.meeting_id.clone(),
            line.meeting_title.as_str(),
            line.kind
        ),
        (id.clone(), "Launch review", SearchKind::Segment)
    );
    assert_eq!(
        line.text,
        "I can draft it, but we have not decided who owns pricing."
    );
    assert_eq!(line.who.as_deref(), Some("Them"));
    assert!(line.start_s.is_some());
    let segments = app.meetings.detail(&id).unwrap().segments;
    assert!(segments.iter().any(|s| s.id.0 == line.reference));

    // The model got the question and the whole meeting, each line with its number.
    let request = last_request(&app.model);
    assert!(
        request.starts_with("Meeting 1: \"Launch review\", ")
            && request.ends_with("\n\nQuestion: Who owns pricing?\n"),
        "{request}"
    );
    assert!(
        request.contains("\n[5] Them: I can draft it, but we have not decided who owns pricing.\n"),
        "{request}"
    );
    assert!(
        request.contains("\n[1] Them: Thanks for joining."),
        "{request}"
    );
    assert!(!request.contains("Meeting 2"), "{request}");
    assert_eq!(requests(&app.model), 1);
}

#[test]
fn an_answer_with_no_statement_says_how_many_lines_the_model_read() {
    let app = app(Some(reply(json!([]))));
    let id = record(&app.meetings, "Launch review");
    let answer = app
        .meetings
        .ask(&one(&id), "What is the Kubernetes plan?")
        .unwrap();
    let ChatAnswer::NoAnswer { read } = answer else {
        panic!("an answer: {answer:?}");
    };
    // The seven segments of the fixture, less the echoes.
    assert!((4..=7).contains(&read), "{read}");

    // A question with no letter and no digit does not go to the model.
    assert!(app.meetings.ask(&one(&id), " ?! ").is_err());
    assert_eq!(requests(&app.model), 1);
}

#[test]
fn a_question_about_all_meetings_reads_the_lines_that_the_search_finds_in_each_meeting() {
    let app = app(Some(reply(json!([]))));
    let first = record(&app.meetings, "Launch review");
    let second = record(&app.meetings, "Second review");
    app.meetings
        .ask(&ChatScope::All, "Who owns pricing?")
        .unwrap();
    let request = last_request(&app.model);
    // The older meeting is the first one in the request.
    let (one_at, two_at) = (
        request.find("Meeting 1: \"Launch review\"").unwrap(),
        request.find("Meeting 2: \"Second review\"").unwrap(),
    );
    assert!(one_at < two_at, "{request}");
    assert_eq!(
        request
            .matches("we have not decided who owns pricing")
            .count(),
        2,
        "{request}"
    );

    // A question about one meeting has no line of the other one.
    app.meetings
        .ask(&one(&second), "Who owns pricing?")
        .unwrap();
    let request = last_request(&app.model);
    assert!(
        request.contains("Meeting 1: \"Second review\""),
        "{request}"
    );
    assert!(!request.contains("Launch review"), "{request}");
    let _ = first;
}

#[test]
fn without_the_notes_model_the_chat_says_so() {
    let app = app(None);
    let id = record(&app.meetings, "Launch review");
    assert_eq!(
        app.meetings.ask(&one(&id), "Who owns pricing?").unwrap(),
        ChatAnswer::NoModel
    );
}

#[test]
fn the_chat_does_not_run_during_a_recording() {
    let mut plan = reply(json!([]));
    plan["replyMs"] = json!(1500);
    let app = app(Some(plan));
    let id = record(&app.meetings, "Launch review");

    // A recording that starts during the model call ends the model server.
    let asked = {
        let (meetings, id) = (app.meetings.clone(), id.clone());
        std::thread::spawn(move || meetings.ask(&one(&id), "Who owns pricing?"))
    };
    wait_until("the request to the model", || requests(&app.model) == 1);
    let second = app.meetings.create("Second").unwrap().id;
    app.meetings.start_capture(&second, None).unwrap();
    assert_eq!(asked.join().unwrap().unwrap(), ChatAnswer::Recording);

    // A question during the recording does not start the model.
    assert_eq!(
        app.meetings.ask(&one(&id), "Who owns pricing?").unwrap(),
        ChatAnswer::Recording
    );
    assert_eq!(requests(&app.model), 1);
    app.meetings.stop_capture(&second).unwrap();
}

#[test]
fn the_chat_waits_for_the_enhanced_note_and_the_note_waits_for_the_chat() {
    let mut plan = reply(json!([]));
    plan["replyMs"] = json!(1200);
    let app = app(Some(plan));
    let id = record(&app.meetings, "Launch review");

    // The job for the enhanced note has the notes model: the chat says that it is busy.
    app.meetings.enhance(&id).unwrap();
    wait_until("the request of the job", || requests(&app.model) == 1);
    assert_eq!(
        app.meetings.ask(&one(&id), "Who owns pricing?").unwrap(),
        ChatAnswer::Busy
    );
    wait_until("the end of the job", || {
        let job = app.meetings.detail(&id).unwrap().enhance_job;
        job.is_some_and(|job| matches!(job.state, JobState::Done | JobState::Failed))
    });

    // The chat has the notes model: a job that starts now makes its request after the answer.
    let asked = {
        let (meetings, id) = (app.meetings.clone(), id.clone());
        std::thread::spawn(move || meetings.ask(&one(&id), "Who owns pricing?"))
    };
    wait_until("the request of the chat", || requests(&app.model) == 2);
    app.meetings.enhance(&id).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(requests(&app.model), 2);
    assert!(matches!(
        asked.join().unwrap().unwrap(),
        ChatAnswer::NoAnswer { .. }
    ));
    wait_until("the request of the second job", || {
        requests(&app.model) == 3
    });
}

// ---- The notes model between two questions.

const MINUTE: Duration = Duration::from_secs(60);

fn pricing_answer() -> Value {
    reply(json!([
        { "evidence": [{ "line": 5, "quote": "we have not decided who owns pricing" }],
          "text": "Nobody owns pricing yet." },
    ]))
}

#[test]
fn the_notes_model_stays_in_memory_for_the_next_question() {
    let app = app_that_keeps_the_model(Some(pricing_answer()), MINUTE);
    let id = record(&app.meetings, "Launch review");
    let ask = || app.meetings.ask(&one(&id), "Who owns pricing?").unwrap();

    assert!(matches!(ask(), ChatAnswer::Answered { .. }));
    let first = servers(&app.model);
    assert_eq!(first.len(), 1);
    assert!(matches!(ask(), ChatAnswer::Answered { .. }));
    // The same server answered: the model did not load again.
    assert_eq!(servers(&app.model), first);
    assert_eq!(requests(&app.model), 2);
}

#[test]
fn the_notes_model_of_the_chat_ends_before_an_enhanced_note_and_when_a_recording_starts() {
    let app = app_that_keeps_the_model(Some(pricing_answer()), MINUTE);
    let id = record(&app.meetings, "Launch review");
    let ask = || app.meetings.ask(&one(&id), "Who owns pricing?").unwrap();

    assert!(matches!(ask(), ChatAnswer::Answered { .. }));
    assert_eq!(servers(&app.model).len(), 1);
    // The job for the enhanced note starts its own server. The one of the chat does not stay beside it.
    app.meetings.enhance(&id).unwrap();
    wait_until("the end of the job", || {
        let job = app.meetings.detail(&id).unwrap().enhance_job;
        job.is_some_and(|job| matches!(job.state, JobState::Done | JobState::Failed))
    });
    assert_eq!(servers(&app.model), [0u32; 0]);

    assert!(matches!(ask(), ChatAnswer::Answered { .. }));
    assert_eq!(servers(&app.model).len(), 1);
    let second = start_recording(&app.meetings, "Second");
    wait_until("the end of the server", || servers(&app.model).is_empty());
    assert_eq!(ask(), ChatAnswer::Recording);
    app.meetings.stop_capture(&second).unwrap();
}

#[test]
fn the_notes_model_of_the_chat_ends_when_no_question_uses_it() {
    let idle = Duration::from_secs(1);
    let app = app_that_keeps_the_model(Some(pricing_answer()), idle);
    let id = record(&app.meetings, "Launch review");
    let ask = || app.meetings.ask(&one(&id), "Who owns pricing?").unwrap();
    let asked = Instant::now();
    assert!(matches!(ask(), ChatAnswer::Answered { .. }));
    wait_until("the end of the idle server", || {
        servers(&app.model).is_empty()
    });
    // The server stayed for the idle time after the answer. A count of the servers a short time after the
    // answer is not a safe check: on a busy Mac the count can come after the idle time.
    let stayed = asked.elapsed();
    assert!(stayed >= idle, "the server ended after {stayed:?}");
    // The next question starts it again.
    assert!(matches!(ask(), ChatAnswer::Answered { .. }));

    // With no time to stay, the server ends with the answer.
    let app = app_that_keeps_the_model(Some(pricing_answer()), Duration::ZERO);
    let id = record(&app.meetings, "Launch review");
    let answer = app.meetings.ask(&one(&id), "Who owns pricing?").unwrap();
    assert!(matches!(answer, ChatAnswer::Answered { .. }));
    assert_eq!(servers(&app.model), [0u32; 0]);
}

// ---- The lines that the model reads.

fn spoken(id: &str, track: Track, start_s: f64, text: &str) -> Segment {
    Segment {
        id: SegmentId(id.into()),
        track,
        start_s,
        end_s: start_s + 2.0,
        text: text.into(),
        words: vec![],
        speaker: None,
        closed: true,
    }
}

/// A meeting in the store with these transcript lines and typed notes.
fn meeting_with(store: &mut Store, id: &str, day: i64, lines: &[String], notes: &[&str]) {
    let m = stopped(id, &format!("Meeting {id}"), DAY_0_MS + day * DAY_MS);
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    let segments: Vec<Segment> = lines
        .iter()
        .enumerate()
        .map(|(n, text)| {
            spoken(
                &format!("{id}_s{n:03}"),
                Track::System,
                n as f64 * 5.0,
                text,
            )
        })
        .collect();
    store.upsert_segments(revision, &segments).unwrap();
    if !notes.is_empty() {
        let blocks: Vec<NoteBlock> = notes
            .iter()
            .enumerate()
            .map(|(n, text)| NoteBlock {
                block_id: BlockId(format!("{id}_b{n}")),
                typed_at_s: None,
                text: text.to_string(),
            })
            .collect();
        store
            .save_notes(&m.id, &json!({}), &blocks, &[], 2)
            .unwrap();
    }
}

fn references(picked: &[chat::Picked]) -> Vec<&str> {
    picked.iter().map(|p| p.line.reference.as_str()).collect()
}

#[test]
fn a_long_meeting_gives_the_lines_that_the_search_finds_with_the_lines_around_them() {
    let mut store = Store::open_in_memory().unwrap();
    // 300 lines of 60 characters: more than one request holds.
    let mut lines: Vec<String> = (0..300)
        .map(|n| format!("Row {n:03} was about other work and about nothing more."))
        .collect();
    lines[100] = "Carla said that the invoice total was nine hundred.".into();
    lines[200] = "The invoice total went up after the audit.".into();
    assert!(lines.iter().map(|l| l.len()).sum::<usize>() > chat::REQUEST_CHARS);
    meeting_with(&mut store, "long", 0, &lines, &[]);
    meeting_with(
        &mut store,
        "other",
        1,
        &["The invoice total is not our topic.".to_string()],
        &[],
    );

    let scope = ChatScope::Meeting {
        id: MeetingId("long".into()),
    };
    let picked = chat::lines(&mut store, &scope, "invoice total?", None).unwrap();
    // The two lines with the words, each with the two lines before it and the two lines after it.
    assert_eq!(
        references(&picked),
        [
            "long_s098",
            "long_s099",
            "long_s100",
            "long_s101",
            "long_s102",
            "long_s198",
            "long_s199",
            "long_s200",
            "long_s201",
            "long_s202",
        ]
    );
    let follows: Vec<bool> = picked.iter().map(|p| p.follows).collect();
    assert_eq!(
        follows,
        [false, true, true, true, true, false, true, true, true, true]
    );
    let request = chat::request("invoice total?", &picked, |_| "a day".into());
    assert!(
        request.contains(
            "[5] Them: Row 102 was about other work and about nothing more.\n…\n[6] Them: Row 198"
        ),
        "{request}"
    );
}

#[test]
fn a_question_about_all_meetings_gives_the_older_meeting_first_and_a_typed_note_with_no_lines_around_it(
) {
    let mut store = Store::open_in_memory().unwrap();
    let lines = |topic: &str| -> Vec<String> {
        vec![
            "Good morning.".into(),
            format!("The parking permit {topic}."),
            "Thanks.".into(),
        ]
    };
    meeting_with(
        &mut store,
        "new",
        5,
        &lines("is free now"),
        &["Parking permit: ask Dana", "Buy milk"],
    );
    meeting_with(&mut store, "old", 1, &lines("costs forty"), &[]);

    let picked = chat::lines(&mut store, &ChatScope::All, "parking permit", None).unwrap();
    assert_eq!(
        references(&picked),
        ["old_s000", "old_s001", "old_s002", "new_s000", "new_s001", "new_s002", "new_b0"]
    );
    let note = picked.last().unwrap();
    assert_eq!(
        (note.line.kind, note.line.who.as_deref()),
        (SearchKind::Note, None)
    );
    let request = chat::request("parking permit", &picked, |_| "a day".into());
    assert!(
        request.contains(
            "[6] Them: Thanks.\nTyped notes of the user:\n[7] Parking permit: ask Dana\n"
        ),
        "{request}"
    );

    // A short meeting goes in whole when the question is about that meeting.
    let scope = ChatScope::Meeting {
        id: MeetingId("new".into()),
    };
    let picked = chat::lines(&mut store, &scope, "milk", None).unwrap();
    assert_eq!(
        references(&picked),
        ["new_s000", "new_s001", "new_s002", "new_b0", "new_b1"]
    );
}

// ---- The labelled questions with the real models.

fn stopped(id: &str, title: &str, at_ms: i64) -> Meeting {
    Meeting {
        id: MeetingId(id.into()),
        title: title.into(),
        created_at_ms: at_ms,
        started_at_ms: Some(at_ms),
        ended_at_ms: Some(at_ms + 1_800_000),
        timezone: "UTC".into(),
        state: MeetingState::Stopped,
        audio_dir: String::new(),
        recording_mode: None,
        audio: MeetingAudio::None,
        capture_scope: None,
        program_access: false,
    }
}

/// 3 March 2026, 12:00 UTC: day 0 of the chat fixtures.
const DAY_0_MS: i64 = 1_772_539_200_000;
const DAY_MS: i64 = 86_400_000;

/// Puts the meetings of `fixtures/facts` (not the long one) and of `fixtures/chat/meetings` into the store.
/// A facts meeting has a day in February, in the order of the file names. A chat meeting has the day of its
/// `day:` line. The result has, for each meeting, the id and the text of each line.
fn fixture_meetings(store: &mut Store) -> BTreeMap<String, Vec<(String, String)>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    let mut files: Vec<PathBuf> = ["facts", "chat/meetings"]
        .iter()
        .flat_map(|dir| std::fs::read_dir(fixtures.join(dir)).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "txt"))
        .filter(|path| !path.ends_with("long-all-hands.txt"))
        .collect();
    files.sort();
    let mut lines_of = BTreeMap::new();
    for (number, file) in files.iter().enumerate() {
        let name = file.file_stem().unwrap().to_str().unwrap().to_string();
        let text = std::fs::read_to_string(file).unwrap();
        let body = text.split("== gold\n").next().unwrap();
        let mut rows = body.lines().peekable();
        let title = rows.next().unwrap().trim_start_matches("# ");
        let day = match rows.peek().and_then(|row| row.strip_prefix("day: ")) {
            Some(day) => {
                rows.next();
                day.parse::<i64>().unwrap()
            }
            None => number as i64 - 30,
        };
        let m = stopped(&name, title, DAY_0_MS + day * DAY_MS);
        store.insert_meeting(&m).unwrap();
        let revision = store
            .insert_revision(&m.id, RevisionSource::Live, None, 1)
            .unwrap();
        let (mut segments, mut notes, mut names, mut lines) = (vec![], vec![], vec![], vec![]);
        for (index, raw) in rows.enumerate() {
            let line = match raw.strip_prefix('{') {
                Some(marked) => marked.split_once("} ").unwrap().1,
                None => raw,
            };
            let Some((who, said)) = line.split_once(": ") else {
                continue;
            };
            let id = format!("{name}_{}", index + 2);
            lines.push((id.clone(), said.to_string()));
            if who == "note" {
                notes.push(NoteBlock {
                    block_id: BlockId(id),
                    typed_at_s: None,
                    text: said.into(),
                });
                continue;
            }
            let start_s = index as f64 * 5.0;
            let mut spoken = Segment {
                id: SegmentId(id),
                track: Track::Mic,
                start_s,
                end_s: start_s + 2.0,
                text: said.into(),
                words: vec![],
                speaker: None,
                closed: true,
            };
            if who != "You" {
                let slot = names.iter().position(|n| *n == who).unwrap_or_else(|| {
                    names.push(who);
                    names.len() - 1
                });
                spoken.track = Track::System;
                spoken.speaker = Some(slot as u8);
            }
            segments.push(spoken);
        }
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
        if !notes.is_empty() {
            store.save_notes(&m.id, &json!({}), &notes, &[], 2).unwrap();
        }
        lines_of.insert(name, lines);
    }
    lines_of
}

struct Question {
    kind: String,
    scope: ChatScope,
    text: String,
    /// The answer must cite one line of each group.
    cite: Vec<Vec<String>>,
    /// The answer must have one of the words of each group.
    say: Vec<Vec<String>>,
    /// The answer must cite no line of these meetings: they are about another thing.
    not_cite: Vec<String>,
    /// The meeting that the answer must name as the later one of two that differ. `None`: the answer must
    /// not say that meetings differ. "any": no check.
    later: Option<String>,
}

/// The parts of a cell: `&&` between the groups, `|` between the choices of a group.
fn groups(cell: &str) -> Vec<Vec<String>> {
    cell.split("&&")
        .map(|group| {
            group
                .split('|')
                .map(|choice| choice.trim().to_string())
                .filter(|choice| !choice.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|group| !group.is_empty())
        .collect()
}

fn labelled_questions(lines_of: &BTreeMap<String, Vec<(String, String)>>) -> Vec<Question> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/chat/questions.tsv");
    std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .filter(|row| !row.starts_with('#') && !row.trim().is_empty())
        .map(|row| {
            let cells: Vec<&str> = row.split('\t').collect();
            assert_eq!(cells.len(), 7, "{row}");
            let scope = match cells[1] {
                "all" => ChatScope::All,
                meeting => {
                    assert!(lines_of.contains_key(meeting), "no meeting {meeting}");
                    ChatScope::Meeting {
                        id: MeetingId(meeting.into()),
                    }
                }
            };
            // A choice is "meeting: words of the line". It names each line of the meeting with the words.
            let cite = groups(cells[3])
                .into_iter()
                .map(|group| {
                    let lines: Vec<String> = group
                        .iter()
                        .flat_map(|choice| {
                            let (meeting, words) = choice.split_once(": ").unwrap();
                            let found: Vec<String> = lines_of[meeting]
                                .iter()
                                .filter(|(_, text)| {
                                    text.to_lowercase().contains(&words.to_lowercase())
                                })
                                .map(|(id, _)| id.clone())
                                .collect();
                            assert!(!found.is_empty(), "no line of {meeting} has: {words}");
                            found
                        })
                        .collect();
                    lines
                })
                .collect();
            Question {
                kind: cells[0].into(),
                scope,
                text: cells[2].into(),
                cite,
                say: groups(cells[4]),
                not_cite: groups(cells[5]).into_iter().flatten().collect(),
                later: Some(cells[6].trim().to_string()).filter(|c| !c.is_empty()),
            }
        })
        .collect()
}

/// The checks of one kind of question: how many questions pass each check, and how many pass all of them.
#[derive(Debug, Default, PartialEq, Eq)]
struct Score {
    questions: u32,
    /// An answer for a question that has one, no answer for a question that has none.
    right_state: u32,
    /// A gold line of each group is in the request: the search found it.
    in_request: u32,
    /// The answer cites a gold line of each group.
    cited: u32,
    /// The answer has a word of each group.
    said: u32,
    /// The answer cites no line of a meeting that is about another thing.
    apart: u32,
    /// The answer names the later meeting when two meetings differ, and only then.
    later: u32,
    all: u32,
}

/// The labelled questions with the real models: the search model finds the lines, and the notes model
/// answers. It needs the two models in the models folder (`BIRCHER_MODELS_DIR` names another folder) and the
/// llama-server of the app. `BIRCHER_CHAT_QUESTIONS=3,18` asks only these rows of the file. All rows took 19
/// minutes on a Mac that also ran other programs.
#[test]
#[ignore = "needs the notes model, the search model and llama-server"]
fn the_labelled_questions_get_their_answers() {
    use bircher_lib::embed::{Embedder, Indexer};
    use bircher_lib::jobs::{JobHandler, Jobs};
    use bircher_lib::models;
    use bircher_lib::scheduler::Scheduler;

    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let lines_of = fixture_meetings(&mut store.lock().unwrap());
    let questions = labelled_questions(&lines_of);
    let only: Option<Vec<usize>> = std::env::var("BIRCHER_CHAT_QUESTIONS").ok().map(|rows| {
        rows.split(',')
            .map(|row| row.trim().parse().unwrap())
            .collect()
    });

    let sink = Arc::new(NoEvents);
    let scheduler = Arc::new(Scheduler::default());
    let model_store = |spec| {
        Arc::new(ModelStore::new(
            &models::models_dir().unwrap(),
            spec,
            models::installed_memory_bytes(),
            sink.clone(),
        ))
    };
    let llama = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    let llm = Llm::new(LlmCommand::at(llama));
    let embedder = Arc::new(Embedder::new(
        llm.clone(),
        model_store(ModelSpec::qwen3_embedding_0_6b()),
        scheduler.clone(),
        Duration::from_secs(600),
    ));
    assert!(
        embedder.model().is_some(),
        "the search model is not in the models folder"
    );
    let notes_model = model_store(ModelSpec::gemma_4_12b())
        .usable()
        .expect("the notes model is not in the models folder");

    // The search model reads each meeting, as in the app.
    let indexer: Arc<dyn JobHandler> = Arc::new(Indexer {
        store: store.clone(),
        embedder: embedder.clone(),
    });
    let handlers = std::collections::HashMap::from([(JobKind::Embed, indexer)]);
    let jobs = Jobs::start(store.clone(), handlers, sink, scheduler).unwrap();
    for meeting in lines_of.keys() {
        jobs.enqueue(&MeetingId(meeting.clone()), JobKind::Embed)
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let states: Vec<Job> = lines_of
            .keys()
            .map(|meeting| jobs.list(&MeetingId(meeting.clone())).unwrap()[0].clone())
            .collect();
        if let Some(failed) = states.iter().find(|job| job.state == JobState::Failed) {
            panic!("an embed job failed: {:?}", failed.error);
        }
        if states.iter().all(|job| job.state == JobState::Done) {
            break;
        }
        assert!(Instant::now() < deadline, "the embed jobs did not end");
        std::thread::sleep(Duration::from_millis(100));
    }

    // One server of the notes model for all questions. The app starts one for each question.
    let loading = Instant::now();
    let mut session = llm.session(&notes_model.files[0]).unwrap();
    println!("the notes model is ready after {:?}", loading.elapsed());

    let mut scores: BTreeMap<String, Score> = BTreeMap::new();
    let mut mixed_statements = 0;
    let mut removed_statements = 0;
    let mut seconds: Vec<f64> = vec![];
    for (row, question) in questions.iter().enumerate() {
        if only.as_ref().is_some_and(|rows| !rows.contains(&(row + 1))) {
            continue;
        }
        let vector = embedder.query_vector(&question.text).unwrap();
        let picked = chat::lines(
            &mut store.lock().unwrap(),
            &question.scope,
            &question.text,
            Some(&vector),
        )
        .unwrap();
        let user = chat::request(&question.text, &picked, chat::day_in_words);
        let asked = Instant::now();
        let answer = session
            .complete(Completion {
                system: &chat::system(&picked),
                user: &user,
                schema: &chat::schema(&picked),
                max_tokens: chat::MAX_ANSWER_TOKENS,
            })
            .unwrap();
        let took = asked.elapsed();
        let reading = chat::read(&answer.text, &picked).unwrap();

        let has_answer = !question.cite.is_empty();
        let answered = !reading.statements.is_empty();
        let in_request = question
            .cite
            .iter()
            .all(|group| picked.iter().any(|p| group.contains(&p.line.reference)));
        let cited = question.cite.iter().all(|group| {
            reading
                .statements
                .iter()
                .flat_map(|s| &s.lines)
                .any(|line| group.contains(&line.reference))
        });
        let text = reading
            .statements
            .iter()
            .map(|s| s.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let said = question
            .say
            .iter()
            .all(|group| group.iter().any(|word| text.contains(&word.to_lowercase())));
        let apart = !reading
            .statements
            .iter()
            .flat_map(|s| &s.lines)
            .any(|line| question.not_cite.contains(&line.meeting_id.0));
        let named = reading.later.as_ref().map(|m| m.meeting_id.0.clone());
        let later = question.later.as_deref() == Some("any") || named == question.later;
        let right_state = has_answer == answered;
        let all = right_state && (!has_answer || (cited && said && apart && later));
        let score = scores.entry(question.kind.clone()).or_default();
        score.questions += 1;
        score.right_state += right_state as u32;
        score.in_request += in_request as u32;
        score.cited += (has_answer && cited) as u32;
        score.said += (has_answer && said) as u32;
        score.apart += apart as u32;
        score.later += later as u32;
        seconds.push(took.as_secs_f64());
        score.all += all as u32;
        mixed_statements += reading
            .statements
            .iter()
            .filter(|s| {
                s.lines
                    .iter()
                    .any(|l| l.meeting_id != s.lines[0].meeting_id)
            })
            .count();
        removed_statements += reading.without_evidence.len();

        println!(
            "\n{} [{}] {} | {:?} | {} lines, {} tokens, {} read now, {} written, {took:.1?}",
            if all { "PASS" } else { "FAIL" },
            row + 1,
            question.text,
            question.scope,
            picked.len(),
            answer.prompt_tokens,
            answer.read_tokens,
            answer.completion_tokens,
        );
        println!(
            "  state {right_state}, in request {in_request}, cited {cited}, said {said}, apart {apart}, later {later} ({named:?})"
        );
        for statement in &reading.statements {
            let lines: Vec<&str> = statement
                .lines
                .iter()
                .map(|l| l.reference.as_str())
                .collect();
            println!("  - {} {lines:?}", statement.text);
        }
        for removed in &reading.without_evidence {
            println!("  removed: {removed}");
        }
    }

    println!(
        "\n{:<9} {:>9} {:>11} {:>10} {:>6} {:>5} {:>6} {:>6} {:>4}",
        "kind", "questions", "right state", "in request", "cited", "said", "apart", "later", "all"
    );
    for (kind, s) in &scores {
        println!(
            "{kind:<9} {:>9} {:>11} {:>10} {:>6} {:>5} {:>6} {:>6} {:>4}",
            s.questions, s.right_state, s.in_request, s.cited, s.said, s.apart, s.later, s.all
        );
    }
    seconds.sort_by(f64::total_cmp);
    println!(
        "one answer, with the model in memory: median {:.1} s, longest {:.1} s",
        seconds[seconds.len() / 2],
        seconds[seconds.len() - 1]
    );
    println!("statements that cite lines of two meetings: {mixed_statements}");
    println!("statements that the code removed: {removed_statements}");
    println!(
        "the server of the notes model holds {:.2} GiB",
        session.server_memory_bytes().unwrap_or(0) as f64 / (1u64 << 30) as f64
    );

    // The measured numbers of docs/architecture.md, "Meeting chat". A change here is a change of the answers:
    // read the answers above before you change a number.
    if only.is_none() {
        let score = |numbers: [u32; 8]| {
            let [questions, right_state, in_request, cited, said, apart, later, all] = numbers;
            Score {
                questions,
                right_state,
                in_request,
                cited,
                said,
                apart,
                later,
                all,
            }
        };
        let expected = BTreeMap::from([
            ("all".to_string(), score([7, 7, 7, 7, 7, 7, 7, 7])),
            ("apart".to_string(), score([2, 2, 2, 2, 2, 2, 2, 2])),
            ("conflict".to_string(), score([2, 2, 2, 2, 2, 1, 2, 1])),
            ("none".to_string(), score([8, 7, 8, 0, 0, 8, 8, 7])),
            ("one".to_string(), score([9, 9, 9, 9, 9, 9, 9, 9])),
        ]);
        assert_eq!(scores, expected);
        assert_eq!((mixed_statements, removed_statements), (0, 0));
    }
}
