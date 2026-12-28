//! Work on a meeting after its recording, as jobs that survive a stop of the app (docs/architecture.md,
//! "Jobs"). One worker thread runs the jobs one at a time, oldest first.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::domain::*;
use crate::error::{Error, Result};
use crate::events::{CoreEvent, EventSink};
use crate::scheduler::{ModelCall, Scheduler};
use crate::store::Store;
use crate::{lock, now_ms};

/// A job that the app did not finish runs again once. A job that was `running` at two launches fails.
pub const MAX_ATTEMPTS: u32 = 2;

/// The work of one job kind. It makes each model call through `steps`, so that a second attempt does not
/// repeat a call that the first attempt finished. What it writes outside `steps` must replace what an
/// earlier attempt wrote.
pub trait JobHandler: Send + Sync {
    fn run(&self, job: &Job, steps: &Steps<'_>) -> Result<()>;
}

pub type Handlers = HashMap<JobKind, Arc<dyn JobHandler>>;

/// The model calls of one job.
pub struct Steps<'a> {
    store: &'a Mutex<Store>,
    sink: &'a dyn EventSink,
    scheduler: &'a Scheduler,
    job: JobId,
}

impl Steps<'_> {
    /// The output of the step `step` for `input`. When the job already has a run of this step with the same
    /// input and the same provenance, that output comes back and `call` does not run. Otherwise `call` runs
    /// and its output replaces the run of the step.
    pub fn run(
        &self,
        step: &str,
        provenance: &Provenance,
        input: &str,
        call: impl FnOnce() -> Result<String>,
    ) -> Result<String> {
        let input_hash = sha256_hex(input.as_bytes());
        let stored = lock(self.store).inference_run(self.job, step)?;
        if let Some(run) = stored {
            if run.input_hash == input_hash && run.provenance == *provenance {
                return Ok(run.output);
            }
        }
        let began = Instant::now();
        let output = call()?;
        lock(self.store).put_inference_run(&InferenceRun {
            job_id: self.job,
            step: step.into(),
            provenance: provenance.clone(),
            input_hash,
            output: output.clone(),
            duration_ms: began.elapsed().as_millis() as i64,
            created_at_ms: now_ms(),
        })?;
        Ok(output)
    }

    /// `Interrupted` while a recording runs. A handler asks this before it starts a model server.
    pub fn model_may_start(&self) -> Result<()> {
        if self.scheduler.speech_runs() {
            return Err(Error::Interrupted);
        }
        Ok(())
    }

    /// The turn for one call of the language model, or `Interrupted` while a recording runs. `stop` must end
    /// the model server. A recording that starts during the call runs `stop`: the call then fails, and
    /// `ModelCall::stopped` tells the handler to give `Interrupted` and not the failure.
    pub fn model_call(&self, stop: impl FnOnce() + Send + 'static) -> Result<ModelCall<'_>> {
        self.scheduler.model_call(stop).ok_or(Error::Interrupted)
    }

    /// Stores how far the job is and tells the UI. An error says that the job is gone: its meeting was
    /// deleted, and the handler must stop.
    pub fn progress(&self, progress: JobProgress) -> Result<()> {
        let job = lock(self.store).set_job_progress(self.job, progress)?;
        self.sink.emit(CoreEvent::Job(job));
        Ok(())
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Worker {
    store: Arc<Mutex<Store>>,
    handlers: Handlers,
    sink: Arc<dyn EventSink>,
    scheduler: Arc<Scheduler>,
    /// A job runs now.
    in_job: AtomicBool,
}

pub struct Jobs {
    worker: Arc<Worker>,
    wake: Sender<Wake>,
    /// The worker thread sends on this channel when it has ended and holds the store no more.
    ended: Mutex<Receiver<()>>,
}

/// What the worker thread gets.
enum Wake {
    /// The queue can have a job.
    Work,
    /// `Jobs` drops: the thread ends after the job that runs.
    End,
}

/// `Jobs` waits at most this long for the worker thread when it drops.
const WORKER_END_WAIT: Duration = Duration::from_secs(5);

impl Drop for Jobs {
    /// Waits for the end of a worker thread that has no job, so that the thread does not close the store
    /// later. SQLCipher frees its state when the process ends, and a store that another thread closed at
    /// that moment was a memory fault at the end of a test program (34 of 150 runs of `tests/jobs.rs`). A
    /// job that runs can take minutes: its thread ends alone after the job.
    fn drop(&mut self) {
        let _ = self.wake.send(Wake::End);
        if !self.worker.in_job.load(Ordering::SeqCst) {
            let _ = lock(&self.ended).recv_timeout(WORKER_END_WAIT);
        }
    }
}

impl Jobs {
    /// Puts the jobs that the last run of the app left in `running` back in the queue, or fails them after
    /// `MAX_ATTEMPTS`, and starts the worker thread.
    pub fn start(
        store: Arc<Mutex<Store>>,
        handlers: Handlers,
        sink: Arc<dyn EventSink>,
        scheduler: Arc<Scheduler>,
    ) -> Result<Jobs> {
        let recovered = lock(&store).recover_jobs(MAX_ATTEMPTS, now_ms())?;
        for job in &recovered {
            log::warn!(
                "job {} of meeting {} did not finish in the last run: now {}",
                job.id,
                job.meeting_id,
                job.state.as_str()
            );
        }
        let worker = Arc::new(Worker {
            store,
            handlers,
            sink,
            scheduler,
            in_job: AtomicBool::new(false),
        });
        let (wake, woken) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        let thread_worker = worker.clone();
        thread::Builder::new().name("jobs".into()).spawn(move || {
            thread_worker.run(woken);
            // Before the report: the thread must not hold the store after it.
            drop(thread_worker);
            let _ = end.send(());
        })?;
        for job in recovered {
            worker.sink.emit(CoreEvent::Job(job));
        }
        // The queue can hold jobs from the last run.
        let _ = wake.send(Wake::Work);
        Ok(Jobs {
            worker,
            wake,
            ended: Mutex::new(ended),
        })
    }

    /// The open job of this kind for the meeting, or a new one in the queue.
    pub fn enqueue(&self, meeting: &MeetingId, kind: JobKind) -> Result<Job> {
        let job = {
            // The worker needs the store to start the job, so `queued` goes out before `running`.
            let mut store = lock(&self.worker.store);
            let job = store.enqueue_job(meeting, kind, now_ms())?;
            self.worker.sink.emit(CoreEvent::Job(job.clone()));
            job
        };
        let _ = self.wake.send(Wake::Work);
        Ok(job)
    }

    /// The jobs of a meeting, oldest first.
    pub fn list(&self, meeting: &MeetingId) -> Result<Vec<Job>> {
        lock(&self.worker.store).jobs(meeting)
    }
}

impl Worker {
    fn run(&self, woken: Receiver<Wake>) {
        while let Ok(Wake::Work) = woken.recv() {
            loop {
                // A job stays in the queue while a recording runs. A recording that starts while the worker
                // takes the job waits for that moment to end, then ends the model call of the job.
                // A guard in the `match` head would hold the store for the whole job.
                let next = self
                    .scheduler
                    .in_the_model_turn(|| lock(&self.store).start_next_job(now_ms()));
                match next {
                    Ok(Some(job)) => {
                        self.in_job.store(true, Ordering::SeqCst);
                        self.run_job(job);
                        self.in_job.store(false, Ordering::SeqCst);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        log::error!("cannot read the job queue: {e}");
                        break;
                    }
                }
            }
        }
    }

    fn run_job(&self, job: Job) {
        self.sink.emit(CoreEvent::Job(job.clone()));
        let steps = Steps {
            store: &self.store,
            sink: self.sink.as_ref(),
            scheduler: &self.scheduler,
            job: job.id,
        };
        let outcome = match self.handlers.get(&job.kind) {
            None => Err(Error::Invalid(format!(
                "this version of Bircher has no work for the job kind {}",
                job.kind.as_str()
            ))),
            // A fault in one job must not end the worker thread.
            Some(handler) => catch_unwind(AssertUnwindSafe(|| handler.run(&job, &steps)))
                .unwrap_or_else(|_| Err(Error::Invalid("the job stopped with a fault".into()))),
        };
        let finished = match outcome {
            // A recording started. The job runs again after it, and the steps that are done keep their
            // answers.
            Err(Error::Interrupted) => {
                log::info!("job {} waits: a recording started", job.id);
                lock(&self.store).requeue_job(job.id)
            }
            outcome => {
                let error = outcome.err().map(|e| e.to_string());
                lock(&self.store).finish_job(job.id, error.as_deref(), now_ms())
            }
        };
        match finished {
            Ok(finished) => {
                if let Some(reason) = &finished.error {
                    log::error!(
                        "job {} of meeting {} failed: {reason}",
                        job.id,
                        job.meeting_id
                    );
                }
                self.sink.emit(CoreEvent::Job(finished));
            }
            // The meeting was deleted while its job ran.
            Err(Error::NotFound(_)) => log::info!("job {} ended: its meeting is gone", job.id),
            Err(e) => log::error!("cannot store the end of job {}: {e}", job.id),
        }
    }
}
