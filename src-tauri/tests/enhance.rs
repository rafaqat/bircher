//! The enhanced note from end to end: a recorded meeting, the job, a program that stands in for
//! llama-server, and the note with its sources.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::llm::{Llm, LlmCommand};
use bircher_lib::meetings::Meetings;
use bircher_lib::models::{Licence, ModelFile, ModelRevision, ModelSpec, ModelStore};
use bircher_lib::templates::TemplateId;
use serde_json::{json, Value};

#[derive(Default)]
struct Collect(Mutex<Vec<(JobId, JobState)>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Job(job) = event {
            self.0.lock().unwrap().push((job.id, job.state));
        }
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// What the fake model answers to each request.
fn reply(facts: Value) -> Value {
    json!({
        "reply": {
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": json!({ "facts": facts }).to_string() },
            }],
            "usage": { "prompt_tokens": 200, "completion_tokens": 100 },
        }
    })
}

struct App {
    meetings: Meetings,
    sink: Arc<Collect>,
    /// The "model file": the plan of the fake llama-server.
    model: PathBuf,
    _dir: tempfile::TempDir,
}

/// A data folder with a worker for enhanced notes. The model store holds one file that passes its size
/// check, when `plan` is given. A note starts only when a test asks for it.
fn app(plan: Option<Value>) -> App {
    let app = app_with_automatic_notes(plan);
    let settings = Settings {
        auto_enhance: false,
        ..Settings::default()
    };
    app.meetings.set_settings(settings).unwrap();
    app
}

/// The same with the settings of a new installation: the end of a recording starts the note.
fn app_with_automatic_notes(plan: Option<Value>) -> App {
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
    if plan.is_some() {
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, text).unwrap();
    }
    let models = Arc::new(ModelStore::new(
        &dir.path().join("models"),
        spec,
        32 << 30,
        sink.clone(),
    ));
    let fake = repo.join("src-tauri/tests/fixtures/fake-llama-server.mjs");
    meetings
        .start_enhancer(Llm::new(LlmCommand::at(fake)), models)
        .unwrap();
    App {
        meetings,
        sink,
        model,
        _dir: dir,
    }
}

/// Starts the recording of the fixture meeting and waits for its last utterance: seven segments, four of
/// them on the system track.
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

/// Records the fixture meeting.
fn record(meetings: &Meetings) -> MeetingId {
    let id = start_recording(meetings);
    meetings.stop_capture(&id).unwrap();
    id
}

/// How many requests came to the fake model servers of this app.
fn requests(model: &Path) -> u32 {
    let file = PathBuf::from(format!("{}.requests", model.display()));
    std::fs::read_to_string(file).map_or(0, |n| n.parse().unwrap())
}

fn wait_for_the_job(meetings: &Meetings, id: &MeetingId) -> Job {
    wait_until("the end of the job", || {
        let job = meetings.detail(id).unwrap().enhance_job;
        job.is_some_and(|job| matches!(job.state, JobState::Done | JobState::Failed))
    });
    meetings.detail(id).unwrap().enhance_job.unwrap()
}

/// The facts that the fake model reports for the fixture meeting. The request has these lines:
/// [3] Them: Agreed. Priya suggested we move the beta to March fifteenth.
/// [5] Them: I can draft it, but we have not decided who owns pricing.
/// [7] Them: Okay. One blocker is the audio permission prompt on older Macs.
/// [8] Ask Sam about the prompt        (the typed note)
fn fixture_facts() -> Value {
    json!([
        // The model says "decision". The words only report a suggestion.
        { "evidence": [{ "line": 3, "quote": "move the beta to March fifteenth" }],
          "kind": "decision", "text": "Move the beta to March 15.", "owner": null, "due": null },
        { "evidence": [{ "line": 5, "quote": "I can draft it" }, { "line": 4, "quote": "revised proposal by Friday" }],
          "kind": "action", "text": "Draft the revised proposal.", "owner": null, "due": "Friday" },
        { "evidence": [{ "line": 5, "quote": "not decided who owns pricing" }],
          "kind": "open_question", "text": "Who owns pricing?", "owner": null, "due": null },
        // The model names line 1. The words are in line 7.
        { "evidence": [{ "line": 1, "quote": "audio permission prompt on older Macs" }],
          "kind": "blocker", "text": "The audio permission prompt on older Macs.", "owner": null, "due": null },
        // Nobody said this.
        { "evidence": [{ "line": 2, "quote": "we agreed to ship in April" }],
          "kind": "decision", "text": "Ship in April.", "owner": null, "due": null },
        { "evidence": [{ "line": 8, "quote": "Ask Sam about the prompt" }],
          "kind": "action", "text": "Ask Sam about the prompt.", "owner": "You", "due": null },
    ])
}

fn type_a_note(meetings: &Meetings, id: &MeetingId) {
    let blocks = vec![BlockInput {
        block_id: BlockId("b-sam".into()),
        typed_at_ms: None,
        text: "Ask Sam about the prompt".into(),
    }];
    meetings
        .save_notes(id, json!({ "type": "doc" }), blocks)
        .unwrap();
}

/// (block id, block text, the texts of its sources)
fn shown(note: &EnhancedNote) -> Vec<(String, String, Vec<String>)> {
    note.revision
        .blocks
        .iter()
        .map(|block| {
            let sources = note
                .citations
                .iter()
                .filter(|c| c.block_id == block.block_id)
                .map(|c| match &c.passage {
                    Passage::Segment { text, track, .. } => format!("{}: {text}", track.as_str()),
                    Passage::Note { text, .. } => format!("note: {text}"),
                })
                .collect();
            (block.block_id.0.clone(), block.text.clone(), sources)
        })
        .collect()
}

fn row(id: &str, text: &str, sources: &[&str]) -> (String, String, Vec<String>) {
    (
        id.into(),
        text.into(),
        sources.iter().map(|s| s.to_string()).collect(),
    )
}

#[test]
fn a_meeting_gets_an_enhanced_note_and_each_fact_in_it_has_a_source_that_holds_its_words() {
    let app = app(Some(reply(fixture_facts())));
    let id = record(&app.meetings);
    type_a_note(&app.meetings, &id);
    assert_eq!(app.meetings.detail(&id).unwrap().enhanced, None);

    let queued = app.meetings.enhance(&id).unwrap();
    assert_eq!(
        (queued.kind, queued.meeting_id.clone()),
        (JobKind::Enhance, id.clone())
    );
    let job = wait_for_the_job(&app.meetings, &id);
    assert_eq!(
        (job.id, job.state, job.error),
        (queued.id, JobState::Done, None)
    );

    let detail = app.meetings.detail(&id).unwrap();
    let note = detail.enhanced.clone().unwrap();
    let pricing = "system: I can draft it, but we have not decided who owns pricing.";
    assert_eq!(
        shown(&note),
        [
            row("e_h_action", "Action items", &[]),
            row(
                "e_2",
                "Draft the revised proposal. (no owner, due Friday)",
                &[
                    pricing,
                    "mic: Can someone send the revised proposal by Friday?"
                ]
            ),
            row(
                "e_5",
                "Ask Sam about the prompt. (You)",
                &["note: Ask Sam about the prompt"]
            ),
            row("e_h_open_question", "Open questions", &[]),
            row("e_3", "Who owns pricing?", &[pricing]),
            row("e_h_blocker", "Blockers", &[]),
            // The citation moved to the line that holds the quote.
            row(
                "e_4",
                "The audio permission prompt on older Macs.",
                &["system: Okay. One blocker is the audio permission prompt on older Macs."]
            ),
            row("e_h_proposal", "Suggested, not agreed", &[]),
            row(
                "e_1",
                "Move the beta to March 15.",
                &["system: Agreed. Priya suggested we move the beta to March fifteenth."]
            ),
        ]
    );
    // "Ship in April" has no words in the meeting, so it is not in the note.
    assert!(!note
        .revision
        .blocks
        .iter()
        .any(|b| b.text.contains("April")));
    // The typed notes of the user are as they were.
    assert_eq!(
        detail.notes.unwrap().blocks[0].text,
        "Ask Sam about the prompt"
    );

    // What the model got, and what the job kept about the call.
    let request: Value = serde_json::from_slice(
        &std::fs::read(format!("{}.request.json", app.model.display())).unwrap(),
    )
    .unwrap();
    assert_eq!(
        request["body"]["messages"][1]["content"],
        "Transcript:\n\
         [1] Them: Thanks for joining. Let's review the launch plan for the notes app.\n\
         [2] You: Sure. I think we should ship the capture work first.\n\
         [3] Them: Agreed. Priya suggested we move the beta to March fifteenth.\n\
         [4] You: Can someone send the revised proposal by Friday?\n\
         [5] Them: I can draft it, but we have not decided who owns pricing.\n\
         [6] You: Let's leave pricing open and revisit it next week.\n\
         [7] Them: Okay. One blocker is the audio permission prompt on older Macs.\n\
         \n\
         Notes that the user typed in the meeting:\n\
         [8] Ask Sam about the prompt\n"
    );
    let runs = app.meetings.inference_runs(job.id).unwrap();
    assert_eq!(
        runs.iter()
            .map(|r| (r.step.as_str(), r.provenance.clone()))
            .collect::<Vec<_>>(),
        [(
            "facts-0",
            Provenance {
                model_id: "test-model".into(),
                model_revision: "rev1".into(),
                quantisation: "Q4".into(),
                prompt_version: "facts-2".into(),
            }
        )]
    );
    // A running job also reports its parts (tests/long_meeting.rs).
    let mut states = app.sink.0.lock().unwrap().clone();
    states.dedup();
    assert_eq!(
        states,
        [
            (job.id, JobState::Queued),
            (job.id, JobState::Running),
            (job.id, JobState::Done)
        ]
    );
    // The server of the job ended with the job.
    let pid = std::fs::read_to_string(format!("{}.pid", app.model.display())).unwrap();
    wait_until("the end of the model server", || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .output()
            .unwrap()
            .status
            .success()
    });

    // A rebuild gives the transcript new segments. The sources of the note keep their text.
    app.meetings.rebuild_transcript(&id).unwrap();
    let rebuilt = app.meetings.detail(&id).unwrap();
    assert_ne!(rebuilt.revision.unwrap().id, detail.revision.unwrap().id);
    assert_eq!(rebuilt.enhanced.unwrap(), note);

    // The meeting and all that belongs to it can be deleted.
    app.meetings.delete(&id).unwrap();
    assert_eq!(app.meetings.list().unwrap(), vec![]);
}

#[test]
fn a_meeting_with_another_template_gets_the_prompt_and_the_sections_of_that_template() {
    let facts = json!([
        { "evidence": [{ "line": 3, "quote": "move the beta to March fifteenth" }],
          "kind": "prediction", "text": "The beta moves to March 15.", "owner": null, "due": null },
        // The talk template has no owner: the note does not show this one.
        { "evidence": [{ "line": 7, "quote": "audio permission prompt on older Macs" }],
          "kind": "point", "text": "The audio permission prompt stops older Macs.", "owner": "Sam", "due": null },
    ]);
    let app = app(Some(reply(facts)));
    let id = record(&app.meetings);
    let other = app.meetings.create("Budget").unwrap().id;
    assert_eq!(
        app.meetings.detail(&id).unwrap().template,
        TemplateId::Meeting
    );

    app.meetings.set_template(&id, TemplateId::Talk).unwrap();
    assert_eq!(app.meetings.detail(&id).unwrap().template, TemplateId::Talk);
    assert_eq!(
        app.meetings.detail(&other).unwrap().template,
        TemplateId::Meeting
    );

    app.meetings.enhance(&id).unwrap();
    let job = wait_for_the_job(&app.meetings, &id);
    assert_eq!((job.state, job.error), (JobState::Done, None));
    let note = app.meetings.detail(&id).unwrap().enhanced.unwrap();
    assert_eq!(
        shown(&note),
        [
            row("e_h_point", "Main points", &[]),
            row(
                "e_2",
                "The audio permission prompt stops older Macs.",
                &["system: Okay. One blocker is the audio permission prompt on older Macs."]
            ),
            row("e_h_prediction", "Predictions", &[]),
            row(
                "e_1",
                "The beta moves to March 15.",
                &["system: Agreed. Priya suggested we move the beta to March fifteenth."]
            ),
        ]
    );

    let request: Value = serde_json::from_slice(
        &std::fs::read(format!("{}.request.json", app.model.display())).unwrap(),
    )
    .unwrap();
    let system = request["body"]["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.starts_with("You read the transcript of a talk, an interview, a podcast or a video"),
        "{system}"
    );
    assert_eq!(
        request["body"]["response_format"]["json_schema"]["schema"]["properties"]["facts"]["items"]
            ["properties"]["kind"]["enum"],
        json!(["open_question", "point", "prediction", "advice"])
    );
    let runs = app.meetings.inference_runs(job.id).unwrap();
    assert_eq!(runs[0].provenance.prompt_version, "facts-2+talk-1");

    assert!(matches!(
        app.meetings
            .set_template(&MeetingId("no-such-meeting".into()), TemplateId::Talk),
        Err(bircher_lib::error::Error::NotFound(_))
    ));
}

#[test]
fn the_user_edits_the_note_and_its_sources() {
    let app = app(Some(reply(fixture_facts())));
    let id = record(&app.meetings);
    type_a_note(&app.meetings, &id);
    let other = record(&app.meetings);
    app.meetings.enhance(&id).unwrap();
    wait_for_the_job(&app.meetings, &id);
    let detail = app.meetings.detail(&id).unwrap();
    let note = detail.enhanced.unwrap();
    let segment = |start: &str| {
        let found = detail.segments.iter().find(|s| s.text.starts_with(start));
        Source::Segment(found.unwrap().id.clone())
    };
    let block = |id: &str, text: &str, sources: Vec<Source>| CitedBlockInput {
        block_id: BlockId(id.into()),
        text: text.into(),
        sources,
    };

    // The user keeps three blocks: one with a changed text and one source less, one with a new source,
    // and one new line with no source.
    let edit = vec![
        block(
            "e_2",
            "Them: draft the proposal by Friday",
            vec![segment("Can someone")],
        ),
        block(
            "e_5",
            "Ask Sam about the prompt. (You)",
            vec![
                Source::Note(BlockId("b-sam".into())),
                segment("Okay. One blocker"),
            ],
        ),
        block("b_new", "Check the budget", vec![]),
    ];
    let citations = app
        .meetings
        .save_enhanced_notes(
            &id,
            note.revision.id,
            json!({ "type": "doc", "content": [] }),
            edit,
        )
        .unwrap();
    let saved = app.meetings.detail(&id).unwrap().enhanced.unwrap();
    assert_eq!(saved.citations, citations);
    assert_eq!(saved.revision.id, note.revision.id);
    assert_eq!(
        saved.revision.doc_json,
        json!({ "type": "doc", "content": [] })
    );
    assert_eq!(
        shown(&saved),
        [
            row(
                "e_2",
                "Them: draft the proposal by Friday",
                &["mic: Can someone send the revised proposal by Friday?"]
            ),
            row(
                "e_5",
                "Ask Sam about the prompt. (You)",
                &[
                    "system: Okay. One blocker is the audio permission prompt on older Macs.",
                    "note: Ask Sam about the prompt"
                ]
            ),
            row("b_new", "Check the budget", &[]),
        ]
    );

    // A source must be text of this meeting.
    let foreign = app.meetings.detail(&other).unwrap().segments[0].id.clone();
    for (sources, reason) in [
        (
            vec![Source::Segment(foreign.clone())],
            format!("invalid input: the source Segment(SegmentId(\"{}\")) of block e_2 is not text of this meeting", foreign.0),
        ),
        (
            vec![Source::Note(BlockId("b-other".into()))],
            "invalid input: the enhanced note does not cite the typed note b-other".to_string(),
        ),
    ] {
        let error = app
            .meetings
            .save_enhanced_notes(&id, note.revision.id, json!({}), vec![block("e_2", "x", sources)])
            .unwrap_err();
        assert_eq!(error.to_string(), reason);
    }
    let twice = vec![block("e_2", "x", vec![]), block("e_2", "y", vec![])];
    assert_eq!(
        app.meetings
            .save_enhanced_notes(&id, note.revision.id, json!({}), twice)
            .unwrap_err()
            .to_string(),
        "invalid input: block id e_2 appears twice"
    );
    // A refused save changes nothing.
    assert_eq!(app.meetings.detail(&id).unwrap().enhanced.unwrap(), saved);
    // The note of one meeting is not a note of another meeting, and typed notes are not an enhanced note.
    let typed = app.meetings.detail(&id).unwrap().notes.unwrap().id;
    for (meeting, revision) in [(&other, note.revision.id), (&id, typed)] {
        assert_eq!(
            app.meetings
                .save_enhanced_notes(meeting, revision, json!({}), vec![])
                .unwrap_err()
                .to_string(),
            format!("not found: enhanced note {revision} of meeting {meeting}")
        );
    }

    // A second run writes a new note. The edit of the user stays in the older revision.
    app.meetings.enhance(&id).unwrap();
    wait_until("the second note", || {
        let detail = app.meetings.detail(&id).unwrap();
        detail
            .enhanced
            .is_some_and(|n| n.revision.id != note.revision.id)
            && detail
                .enhance_job
                .is_some_and(|j| j.state == JobState::Done)
    });
    let second = app.meetings.detail(&id).unwrap().enhanced.unwrap();
    assert_eq!(shown(&second), shown(&note));

    // An editor that still shows the first note saves late. The save goes to the first note.
    let late = vec![block("e_2", "A late edit", vec![])];
    app.meetings
        .save_enhanced_notes(&id, note.revision.id, json!({ "late": true }), late)
        .unwrap();
    assert_eq!(app.meetings.detail(&id).unwrap().enhanced.unwrap(), second);

    // After a rebuild the transcript has new segments. The note keeps its sources, and an edit can
    // name them and the new segments.
    app.meetings.rebuild_transcript(&id).unwrap();
    let rebuilt = app.meetings.detail(&id).unwrap();
    let new_friday = rebuilt
        .segments
        .iter()
        .find(|s| s.text.starts_with("Can someone"))
        .unwrap();
    let old_friday = segment("Can someone");
    assert_ne!(Source::Segment(new_friday.id.clone()), old_friday);
    let edit = vec![block(
        "e_2",
        "Draft the proposal",
        vec![old_friday, Source::Segment(new_friday.id.clone())],
    )];
    app.meetings
        .save_enhanced_notes(&id, second.revision.id, json!({}), edit)
        .unwrap();
    let friday = "mic: Can someone send the revised proposal by Friday?";
    assert_eq!(
        shown(&app.meetings.detail(&id).unwrap().enhanced.unwrap()),
        [row("e_2", "Draft the proposal", &[friday, friday])]
    );
}

#[test]
fn a_meeting_that_cannot_get_a_note_gives_the_reason() {
    // No model on this Mac: the job fails with the reason.
    let app = app(None);
    let id = record(&app.meetings);
    app.meetings.enhance(&id).unwrap();
    let job = wait_for_the_job(&app.meetings, &id);
    assert_eq!(
        (job.state, job.error.as_deref()),
        (
            JobState::Failed,
            Some("language model: the notes model is not on this Mac. Download it in \"Notes model\".")
        )
    );
    assert_eq!(app.meetings.detail(&id).unwrap().enhanced, None);

    // No transcript and no notes: no job.
    let empty = app.meetings.create("Empty").unwrap();
    assert_eq!(
        app.meetings.enhance(&empty.id).unwrap_err().to_string(),
        "invalid input: the meeting has no transcript and no notes"
    );
    assert_eq!(app.meetings.detail(&empty.id).unwrap().enhance_job, None);

    // A meeting that records: no job.
    let live = app.meetings.create("Live").unwrap();
    app.meetings.start_capture(&live.id, None).unwrap();
    assert_eq!(
        app.meetings.enhance(&live.id).unwrap_err().to_string(),
        "invalid input: the meeting records. Stop the recording first."
    );
    app.meetings.stop_capture(&live.id).unwrap();
}

#[test]
fn a_model_that_stops_fails_the_job_and_a_meeting_with_no_fact_gets_a_note_that_says_so() {
    let stops = app(Some(json!({ "dropRequest": true })));
    let id = record(&stops.meetings);
    stops.meetings.enhance(&id).unwrap();
    let job = wait_for_the_job(&stops.meetings, &id);
    let error = job.error.unwrap();
    assert!(
        job.state == JobState::Failed
            && error.starts_with("language model: no answer from the model: ")
            && error.ends_with("fake llama-server: out of memory"),
        "{error}"
    );
    assert_eq!(stops.meetings.detail(&id).unwrap().enhanced, None);

    let nothing = app(Some(reply(json!([]))));
    let id = record(&nothing.meetings);
    nothing.meetings.enhance(&id).unwrap();
    assert_eq!(
        wait_for_the_job(&nothing.meetings, &id).state,
        JobState::Done
    );
    assert_eq!(
        shown(&nothing.meetings.detail(&id).unwrap().enhanced.unwrap()),
        [row(
            "e_none",
            "The model found no decision, action, question, blocker, suggestion or date in this meeting.",
            &[]
        )]
    );
}

#[test]
fn a_meeting_deleted_while_its_note_is_written_leaves_nothing_and_the_next_job_runs() {
    let mut plan = reply(fixture_facts());
    plan["loadMs"] = json!(700);
    let app = app(Some(plan));
    let id = record(&app.meetings);
    let other = record(&app.meetings);

    let job = app.meetings.enhance(&id).unwrap();
    wait_until("the start of the job", || {
        let events = app.sink.0.lock().unwrap();
        events.contains(&(job.id, JobState::Running))
    });
    app.meetings.delete(&id).unwrap();

    // The worker ends the job of the deleted meeting and goes on with the next job.
    app.meetings.enhance(&other).unwrap();
    assert_eq!(
        wait_for_the_job(&app.meetings, &other).state,
        JobState::Done
    );
    assert!(app.meetings.detail(&other).unwrap().enhanced.is_some());
    // The answer of the model about the deleted meeting is not in the database.
    assert_eq!(app.meetings.inference_runs(job.id).unwrap(), vec![]);
    assert_eq!(
        app.meetings.detail(&id).unwrap_err().to_string(),
        format!("not found: meeting {id}")
    );
    let events = app.sink.0.lock().unwrap();
    assert!(
        !events
            .iter()
            .any(|(id, state)| *id == job.id && *state == JobState::Done),
        "{events:?}"
    );
}

#[test]
fn a_meeting_gets_its_enhanced_note_when_its_recording_ends() {
    let app = app_with_automatic_notes(Some(reply(fixture_facts())));
    let id = start_recording(&app.meetings);
    // Nothing for the language model while the recording runs.
    assert_eq!(app.meetings.detail(&id).unwrap().enhance_job, None);
    assert_eq!(requests(&app.model), 0);

    app.meetings.stop_capture(&id).unwrap();
    let job = wait_for_the_job(&app.meetings, &id);
    assert_eq!(
        (job.state, job.attempts, job.error),
        (JobState::Done, 1, None)
    );
    assert_eq!(requests(&app.model), 1);
    let note = app.meetings.detail(&id).unwrap().enhanced.unwrap();
    assert!(
        shown(&note).contains(&row(
            "e_2",
            "Draft the revised proposal. (no owner, due Friday)",
            &[
                "system: I can draft it, but we have not decided who owns pricing.",
                "mic: Can someone send the revised proposal by Friday?"
            ]
        )),
        "{:?}",
        shown(&note)
    );
}

#[test]
fn no_note_starts_by_itself_with_the_setting_off_or_without_the_model() {
    let off = app(Some(reply(fixture_facts())));
    let without_model = app_with_automatic_notes(None);
    for app in [&off, &without_model] {
        let id = record(&app.meetings);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(app.meetings.detail(&id).unwrap().enhance_job, None);
        let events = app.sink.0.lock().unwrap();
        assert_eq!(*events, vec![]);
    }
    assert_eq!(requests(&off.model), 0);
}

#[test]
fn a_note_that_the_user_asks_for_during_another_recording_waits_for_its_end() {
    let app = app(Some(reply(fixture_facts())));
    let first = record(&app.meetings);
    let second = start_recording(&app.meetings);

    let job = app.meetings.enhance(&first).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let waiting = app.meetings.detail(&first).unwrap().enhance_job.unwrap();
    assert_eq!((waiting.state, waiting.attempts), (JobState::Queued, 0));
    assert_eq!(requests(&app.model), 0);

    app.meetings.stop_capture(&second).unwrap();
    let done = wait_for_the_job(&app.meetings, &first);
    assert_eq!(
        (done.id, done.state, done.error),
        (job.id, JobState::Done, None)
    );
    assert_eq!(requests(&app.model), 1);
    // The setting is off in this app, so the second meeting got no job.
    assert_eq!(app.meetings.detail(&second).unwrap().enhance_job, None);
}
