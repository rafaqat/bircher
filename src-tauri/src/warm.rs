//! A model server that stays in memory between its calls, so that the second call does not wait for the
//! model to load. It ends when a recording starts, when no call used it for some time, and on `release`.
//! With an idle time of zero it ends after each call.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::llm::LlmSession;
use crate::lock;
use crate::scheduler::{Kept, Scheduler};

pub struct WarmServer {
    scheduler: Arc<Scheduler>,
    /// The server ends when it had no call for this time.
    idle: Duration,
    running: Arc<Mutex<Option<Running>>>,
}

struct Running {
    session: LlmSession,
    kept: Kept,
    last_call: Instant,
}

impl WarmServer {
    pub fn new(scheduler: Arc<Scheduler>, idle: Duration) -> WarmServer {
        WarmServer {
            scheduler,
            idle,
            running: Arc::default(),
        }
    }

    /// Runs `call` with the server. `start` starts the server when it is not in memory. One call runs at a
    /// time: a second one waits. `Interrupted` while a recording runs, and when a recording ended the server
    /// during the call.
    pub fn call<T>(
        &self,
        start: impl FnOnce() -> Result<LlmSession>,
        call: impl FnOnce(&mut LlmSession) -> Result<T>,
    ) -> Result<T> {
        let mut running = lock(&self.running);
        if running.as_ref().is_some_and(|r| r.kept.stopped()) {
            *running = None;
        }
        if running.is_none() {
            if self.scheduler.speech_runs() {
                return Err(Error::Interrupted);
            }
            let session = start()?;
            // A recording that started while the model loaded: the session drops and its server ends.
            let kept = self
                .scheduler
                .keep(session.stopper())
                .ok_or(Error::Interrupted)?;
            *running = Some(Running {
                session,
                kept,
                last_call: Instant::now(),
            });
            if !self.idle.is_zero() {
                self.end_when_idle();
            }
        }
        let Some(server) = running.as_mut() else {
            return Err(Error::Model("the model server did not start".into()));
        };
        let result = call(&mut server.session);
        server.last_call = Instant::now();
        let stopped = server.kept.stopped();
        // After a fault, the next call starts a new server.
        if result.is_err() || self.idle.is_zero() {
            *running = None;
        }
        match result {
            // A recording ended the server in the middle of the call.
            Err(_) if stopped => Err(Error::Interrupted),
            result => result,
        }
    }

    /// Ends the server and frees its memory. A call that runs ends first. The next call starts a server.
    pub fn release(&self) {
        *lock(&self.running) = None;
    }

    /// Ends the server, and frees its memory, when it had no call for `idle`.
    fn end_when_idle(&self) {
        let (running, idle) = (self.running.clone(), self.idle);
        let look_every = (idle / 4).clamp(Duration::from_millis(20), Duration::from_secs(5));
        thread::spawn(move || loop {
            thread::sleep(look_every);
            let mut running = lock(&running);
            match &*running {
                None => return,
                Some(server) if server.kept.stopped() || server.last_call.elapsed() >= idle => {
                    *running = None;
                    return;
                }
                Some(_) => {}
            }
        });
    }
}
