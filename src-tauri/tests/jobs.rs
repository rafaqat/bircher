//! Durable jobs: the queue, the worker, and what a stop of the app in the middle of a job leaves.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::error::{Error, Result};
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::jobs::{Handlers, JobHandler, Jobs, Steps};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;

#[derive(Default)]
struct Collect(Mutex<Vec<(JobId, JobState, u32)>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Job(job) = event {
            self.0
                .lock()
                .unwrap()
                .push((job.id, job.state, job.attempts));
        }
    }
}

fn open(dir: &std::path::Path) -> (Meetings, Arc<Collect>) {
    let sink = Arc::new(Collect::default());
    let meetings = Meetings::open(
        dir.join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(CaptureCommand::at("/usr/bin/false".into())),
        sink.clone(),
    )
    .unwrap();
    (meetings, sink)
}

fn provenance(prompt_version: &str) -> Provenance {
    Provenance {
        model_id: "gemma-4-12b-it".into(),
        model_revision: "2ae7d41".into(),
        quantisation: "Q4_K_M".into(),
        prompt_version: prompt_version.into(),
    }
}

/// What a handler does after its first step.
#[derive(Clone, Copy)]
enum Then {
    Finish,
    /// The app stops here: the handler never returns.
    Hang,
    Fail,
    Panic,
}

/// Two model calls. Each one counts how many times it really ran.
struct TwoSteps {
    then: Then,
    facts_input: &'static str,
    facts_calls: Arc<AtomicUsize>,
    note_calls: Arc<AtomicUsize>,
}

impl JobHandler for TwoSteps {
    fn run(&self, _: &Job, steps: &Steps<'_>) -> Result<()> {
        let facts = steps.run("facts", &provenance("facts-1"), self.facts_input, || {
            let n = self.facts_calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(format!("facts from call {n}"))
        })?;
        match self.then {
            Then::Finish => {}
            Then::Hang => loop {
                std::thread::park();
            },
            Then::Fail => return Err(Error::Invalid("the model gave no JSON".into())),
            Then::Panic => panic!("a fault in the handler"),
        }
        steps.run("note", &provenance("note-1"), &facts, || {
            self.note_calls.fetch_add(1, Ordering::SeqCst);
            Ok(format!("a note from: {facts}"))
        })?;
        Ok(())
    }
}

struct Counters {
    facts: Arc<AtomicUsize>,
    note: Arc<AtomicUsize>,
}

impl Counters {
    fn new() -> Counters {
        Counters {
            facts: Arc::default(),
            note: Arc::default(),
        }
    }

    fn handlers(&self, then: Then, facts_input: &'static str) -> Handlers {
        let handler: Arc<dyn JobHandler> = Arc::new(TwoSteps {
            then,
            facts_input,
            facts_calls: self.facts.clone(),
            note_calls: self.note.clone(),
        });
        HashMap::from([(JobKind::Enhance, handler)])
    }

    fn calls(&self) -> (usize, usize) {
        (
            self.facts.load(Ordering::SeqCst),
            self.note.load(Ordering::SeqCst),
        )
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_the_end(jobs: &Jobs, meeting: &MeetingId) -> Vec<Job> {
    wait_until("the end of each job", || {
        let all = jobs.list(meeting).unwrap();
        all.iter()
            .all(|j| matches!(j.state, JobState::Done | JobState::Failed))
    });
    jobs.list(meeting).unwrap()
}

#[test]
fn a_job_runs_once_and_keeps_what_produced_each_output() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, sink) = open(dir.path());
    let meeting = meetings.create("Launch review").unwrap();
    let counters = Counters::new();
    let jobs = meetings
        .start_jobs(counters.handlers(Then::Finish, "abc"))
        .unwrap();

    let job = jobs.enqueue(&meeting.id, JobKind::Enhance).unwrap();
    assert_eq!(
        (job.meeting_id.clone(), job.kind, job.attempts),
        (meeting.id.clone(), JobKind::Enhance, 0)
    );
    let done = wait_for_the_end(&jobs, &meeting.id);

    assert_eq!(done.len(), 1);
    assert_eq!(
        (done[0].id, done[0].state, done[0].attempts, &done[0].error),
        (job.id, JobState::Done, 1, &None)
    );
    assert!(done[0].started_at_ms.is_some() && done[0].finished_at_ms.is_some());
    assert_eq!(counters.calls(), (1, 1));
    let runs = meetings.inference_runs(job.id).unwrap();
    assert_eq!(
        runs.iter()
            .map(|r| (
                r.step.as_str(),
                r.provenance.clone(),
                r.input_hash.as_str(),
                r.output.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "facts",
                provenance("facts-1"),
                // SHA-256 of "abc".
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "facts from call 1"
            ),
            (
                "note",
                provenance("note-1"),
                // SHA-256 of "facts from call 1".
                "f2f7c53a8cc32a8e778304cb851b5d26d9d1283b4f41aeded69ce291fb85a904",
                "a note from: facts from call 1"
            ),
        ]
    );
    assert_eq!(
        *sink.0.lock().unwrap(),
        [
            (job.id, JobState::Queued, 0),
            (job.id, JobState::Running, 1),
            (job.id, JobState::Done, 1)
        ]
    );

    // A new request after the end is a new job.
    let again = jobs.enqueue(&meeting.id, JobKind::Enhance).unwrap();
    assert_ne!(again.id, job.id);
    assert_eq!(wait_for_the_end(&jobs, &meeting.id).len(), 2);
    assert_eq!(counters.calls(), (2, 2));
    assert_eq!(
        jobs.enqueue(&MeetingId("no-such-meeting".into()), JobKind::Enhance)
            .unwrap_err()
            .to_string(),
        "not found: meeting no-such-meeting"
    );
}

#[test]
fn a_job_killed_halfway_resumes_once_and_writes_no_duplicate_output() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, sink) = open(dir.path());
    let meeting = meetings.create("Launch review").unwrap();
    let counters = Counters::new();

    // The first run of the app stops after the first model call of the job.
    let first_run = meetings
        .start_jobs(counters.handlers(Then::Hang, "abc"))
        .unwrap();
    let job = first_run.enqueue(&meeting.id, JobKind::Enhance).unwrap();
    wait_until("the first model call", || {
        meetings.inference_runs(job.id).unwrap().len() == 1
    });
    // A second request while the job runs gives the same job.
    assert_eq!(
        first_run.enqueue(&meeting.id, JobKind::Enhance).unwrap().id,
        job.id
    );
    assert_eq!(
        first_run.list(&meeting.id).unwrap()[0].state,
        JobState::Running
    );
    drop(first_run);

    // The second run finds the job in `running` and runs it again. The first call is not repeated.
    let second_run = meetings
        .start_jobs(counters.handlers(Then::Finish, "abc"))
        .unwrap();
    let done = wait_for_the_end(&second_run, &meeting.id);
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].state, done[0].attempts), (JobState::Done, 2));
    assert_eq!(counters.calls(), (1, 1));
    let outputs: Vec<String> = meetings
        .inference_runs(job.id)
        .unwrap()
        .into_iter()
        .map(|r| r.output)
        .collect();
    assert_eq!(
        outputs,
        ["facts from call 1", "a note from: facts from call 1"]
    );
    assert_eq!(
        *sink.0.lock().unwrap(),
        [
            (job.id, JobState::Queued, 0),
            (job.id, JobState::Running, 1),
            // The answer to the second request.
            (job.id, JobState::Running, 1),
            (job.id, JobState::Queued, 1),
            (job.id, JobState::Running, 2),
            (job.id, JobState::Done, 2)
        ]
    );
}

#[test]
fn a_job_that_the_app_left_twice_fails_and_does_not_run_a_third_time() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, _) = open(dir.path());
    let meeting = meetings.create("Launch review").unwrap();
    let counters = Counters::new();
    let mut job_id = 0;
    for run in 1..=2 {
        let jobs = meetings
            .start_jobs(counters.handlers(Then::Hang, "abc"))
            .unwrap();
        if run == 1 {
            job_id = jobs.enqueue(&meeting.id, JobKind::Enhance).unwrap().id;
        }
        wait_until("the job in its attempt", || {
            let job = &jobs.list(&meeting.id).unwrap()[0];
            (job.state, job.attempts) == (JobState::Running, run)
        });
    }

    let third_run = meetings
        .start_jobs(counters.handlers(Then::Finish, "abc"))
        .unwrap();
    let ended = wait_for_the_end(&third_run, &meeting.id);
    assert_eq!(
        (
            ended[0].id,
            ended[0].state,
            ended[0].attempts,
            ended[0].error.as_deref()
        ),
        (
            job_id,
            JobState::Failed,
            2,
            Some("Bircher stopped 2 times while this job ran.")
        )
    );
    assert_eq!(counters.calls(), (1, 0));
    // The user can ask again. That is a new job, and it runs.
    let again = third_run.enqueue(&meeting.id, JobKind::Enhance).unwrap();
    assert_ne!(again.id, job_id);
    let ended = wait_for_the_end(&third_run, &meeting.id);
    assert_eq!(ended[1].state, JobState::Done);
}

#[test]
fn a_failed_job_keeps_its_reason_and_the_next_job_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, _) = open(dir.path());
    let (failing, faulty, fine) = (
        meetings.create("Fails").unwrap(),
        meetings.create("Faults").unwrap(),
        meetings.create("Fine").unwrap(),
    );
    let counters = Counters::new();
    for (meeting, then, reason) in [
        (
            &failing,
            Then::Fail,
            "invalid input: the model gave no JSON",
        ),
        (
            &faulty,
            Then::Panic,
            "invalid input: the job stopped with a fault",
        ),
    ] {
        let jobs = meetings.start_jobs(counters.handlers(then, "abc")).unwrap();
        jobs.enqueue(&meeting.id, JobKind::Enhance).unwrap();
        let ended = wait_for_the_end(&jobs, &meeting.id);
        assert_eq!(
            (ended[0].state, ended[0].error.as_deref()),
            (JobState::Failed, Some(reason))
        );
    }

    // A worker with no work for a kind fails the job with the reason.
    let no_handlers = meetings.start_jobs(Handlers::new()).unwrap();
    no_handlers.enqueue(&fine.id, JobKind::Enhance).unwrap();
    let ended = wait_for_the_end(&no_handlers, &fine.id);
    assert_eq!(
        ended[0].error.as_deref(),
        Some("invalid input: this version of Bircher has no work for the job kind enhance")
    );

    let jobs = meetings
        .start_jobs(counters.handlers(Then::Finish, "abc"))
        .unwrap();
    jobs.enqueue(&fine.id, JobKind::Enhance).unwrap();
    assert_eq!(wait_for_the_end(&jobs, &fine.id)[1].state, JobState::Done);
}

#[test]
fn a_step_with_another_input_runs_again_and_replaces_its_run() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, _) = open(dir.path());
    let meeting = meetings.create("Launch review").unwrap();
    let counters = Counters::new();
    let first_run = meetings
        .start_jobs(counters.handlers(Then::Hang, "the transcript"))
        .unwrap();
    let job = first_run.enqueue(&meeting.id, JobKind::Enhance).unwrap();
    wait_until("the first model call", || {
        meetings.inference_runs(job.id).unwrap().len() == 1
    });
    drop(first_run);

    // Before the app starts again, the transcript changes.
    let second_run = meetings
        .start_jobs(counters.handlers(Then::Finish, "the rebuilt transcript"))
        .unwrap();
    wait_for_the_end(&second_run, &meeting.id);

    assert_eq!(counters.calls(), (2, 1));
    let outputs: Vec<String> = meetings
        .inference_runs(job.id)
        .unwrap()
        .into_iter()
        .map(|r| r.output)
        .collect();
    assert_eq!(
        outputs,
        ["facts from call 2", "a note from: facts from call 2"]
    );
}

#[test]
fn delete_removes_the_jobs_of_a_meeting_and_their_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (meetings, _) = open(dir.path());
    let (gone, kept) = (
        meetings.create("Gone").unwrap(),
        meetings.create("Kept").unwrap(),
    );
    let counters = Counters::new();
    let jobs = meetings
        .start_jobs(counters.handlers(Then::Finish, "abc"))
        .unwrap();
    let gone_job = jobs.enqueue(&gone.id, JobKind::Enhance).unwrap();
    let kept_job = jobs.enqueue(&kept.id, JobKind::Enhance).unwrap();
    wait_for_the_end(&jobs, &gone.id);
    wait_for_the_end(&jobs, &kept.id);

    meetings.delete(&gone.id).unwrap();

    assert_eq!(jobs.list(&gone.id).unwrap(), vec![]);
    assert_eq!(meetings.inference_runs(gone_job.id).unwrap(), vec![]);
    assert_eq!(jobs.list(&kept.id).unwrap().len(), 1);
    assert_eq!(meetings.inference_runs(kept_job.id).unwrap().len(), 2);
}
