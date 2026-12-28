//! Speech comes first. While a recording runs, the capture sidecar holds the speech models. In that time the
//! worker starts no job and no language model server runs. A recording that starts during a model call ends
//! the server of that call.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::lock;

type Stop = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub struct Scheduler {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// The recordings that run now. A second one can start before the first one has told its end.
    recordings: u32,
    /// The model call that runs now: how to end its server, and the flag that tells the call why it failed.
    call: Option<(Stop, Arc<AtomicBool>)>,
    /// The model servers that stay in memory between their calls (the search model, and the notes model for
    /// the chat), in the same form.
    kept: Vec<(Stop, Arc<AtomicBool>)>,
}

impl Scheduler {
    /// A recording starts now and runs until the value drops. The server of the model call that runs now
    /// ends.
    pub fn speech(self: &Arc<Scheduler>) -> Speech {
        let mut state = lock(&self.state);
        state.recordings += 1;
        let kept = std::mem::take(&mut state.kept);
        for (stop, stopped) in state.call.take().into_iter().chain(kept) {
            stopped.store(true, Ordering::SeqCst);
            stop();
        }
        Speech(self.clone())
    }

    pub fn speech_runs(&self) -> bool {
        lock(&self.state).recordings > 0
    }

    /// Waits until no recording runs, then runs `start`. No recording starts during `start`: a job that
    /// `start` takes from the queue is not one that a recording should have kept there.
    pub fn in_the_model_turn<T>(&self, start: impl FnOnce() -> T) -> T {
        let mut state = lock(&self.state);
        while state.recordings > 0 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        start()
    }

    /// The turn for one call of the language model, or `None` while a recording runs. `stop` must end the
    /// model server: it runs when a recording starts during the call.
    pub fn model_call(&self, stop: impl FnOnce() + Send + 'static) -> Option<ModelCall<'_>> {
        let mut state = lock(&self.state);
        if state.recordings > 0 {
            return None;
        }
        let stopped = Arc::new(AtomicBool::new(false));
        state.call = Some((Box::new(stop), stopped.clone()));
        Some(ModelCall {
            scheduler: self,
            stopped,
        })
    }
}

impl Scheduler {
    /// Lets a model server stay in memory between its calls, or gives `None` while a recording runs. `stop`
    /// must end the server: it runs when a recording starts.
    pub fn keep(self: &Arc<Scheduler>, stop: impl FnOnce() + Send + 'static) -> Option<Kept> {
        let mut state = lock(&self.state);
        if state.recordings > 0 {
            return None;
        }
        let stopped = Arc::new(AtomicBool::new(false));
        state.kept.push((Box::new(stop), stopped.clone()));
        Some(Kept {
            scheduler: self.clone(),
            stopped,
        })
    }
}

/// A model server that stays in memory between its calls.
pub struct Kept {
    scheduler: Arc<Scheduler>,
    stopped: Arc<AtomicBool>,
}

impl Kept {
    /// A recording ended the server.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // A server that ended by itself is not stopped later.
        lock(&self.scheduler.state)
            .kept
            .retain(|(_, stopped)| !Arc::ptr_eq(stopped, &self.stopped));
    }
}

/// A recording that runs.
pub struct Speech(Arc<Scheduler>);

impl Drop for Speech {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.recordings -= 1;
        self.0.changed.notify_all();
    }
}

/// One call of the language model that runs.
pub struct ModelCall<'a> {
    scheduler: &'a Scheduler,
    stopped: Arc<AtomicBool>,
}

impl ModelCall<'_> {
    /// A recording started during this call and ended the server.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for ModelCall<'_> {
    fn drop(&mut self) {
        lock(&self.scheduler.state).call = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    #[test]
    fn a_recording_ends_the_model_call_and_no_call_starts_before_its_end() {
        let scheduler = Arc::new(Scheduler::default());
        let stops = Arc::new(AtomicU32::new(0));
        let count = {
            let stops = stops.clone();
            move || {
                stops.fetch_add(1, Ordering::SeqCst);
            }
        };
        let call = scheduler.model_call(count.clone()).unwrap();
        assert!(!call.stopped());

        let speech = scheduler.speech();
        assert!(call.stopped());
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        drop(call);
        assert!(scheduler.model_call(count.clone()).is_none());

        drop(speech);
        let call = scheduler.model_call(count).unwrap();
        assert!(!call.stopped());
        assert_eq!(stops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_call_that_ended_before_the_recording_is_not_stopped() {
        let scheduler = Arc::new(Scheduler::default());
        let stops = Arc::new(AtomicU32::new(0));
        let call = {
            let stops = stops.clone();
            scheduler.model_call(move || {
                stops.fetch_add(1, Ordering::SeqCst);
            })
        };
        drop(call);
        let _speech = scheduler.speech();
        assert_eq!(stops.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_model_turn_comes_when_the_last_of_two_recordings_ends() {
        let scheduler = Arc::new(Scheduler::default());
        let first = scheduler.speech();
        let second = scheduler.speech();
        let (told, waits) = std::sync::mpsc::channel();
        let waiter = {
            let scheduler = scheduler.clone();
            std::thread::spawn(move || {
                scheduler.in_the_model_turn(|| told.send(()).unwrap());
            })
        };
        drop(first);
        assert!(waits.recv_timeout(Duration::from_millis(200)).is_err());
        assert!(scheduler.speech_runs());
        drop(second);
        waits.recv_timeout(Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();
        assert!(!scheduler.speech_runs());
    }

    #[test]
    fn a_recording_ends_the_server_that_stays_in_memory() {
        let scheduler = Arc::new(Scheduler::default());
        let stops = Arc::new(AtomicU32::new(0));
        let count = {
            let stops = stops.clone();
            move || {
                stops.fetch_add(1, Ordering::SeqCst);
            }
        };
        let kept = scheduler.keep(count.clone()).unwrap();
        let call = scheduler.model_call(count.clone()).unwrap();
        assert!(!kept.stopped());

        // A recording ends the two servers.
        let speech = scheduler.speech();
        assert!(kept.stopped() && call.stopped());
        assert_eq!(stops.load(Ordering::SeqCst), 2);
        assert!(scheduler.keep(count.clone()).is_none());
        drop((kept, call, speech));

        // A server that ended by itself is not stopped later.
        let kept = scheduler.keep(count.clone()).unwrap();
        drop(kept);
        let _speech = scheduler.speech();
        assert_eq!(stops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_recording_ends_each_server_that_stays_in_memory() {
        let scheduler = Arc::new(Scheduler::default());
        let stops = Arc::new(Mutex::new(vec![]));
        let stop = |name: &'static str| {
            let stops = stops.clone();
            move || lock(&stops).push(name)
        };
        let first = scheduler.keep(stop("first")).unwrap();
        let second = scheduler.keep(stop("second")).unwrap();
        let third = scheduler.keep(stop("third")).unwrap();
        assert!(!first.stopped() && !second.stopped());
        // The second one ended by itself.
        drop(second);
        let _speech = scheduler.speech();
        assert!(first.stopped() && third.stopped());
        assert_eq!(*lock(&stops), ["first", "third"]);
    }

    #[test]
    fn a_recording_does_not_start_during_the_start_of_a_job() {
        let scheduler = Arc::new(Scheduler::default());
        let (entered, is_inside) = std::sync::mpsc::channel();
        let (order, seen) = std::sync::mpsc::channel();
        let starter = {
            let (scheduler, order) = (scheduler.clone(), order.clone());
            std::thread::spawn(move || {
                scheduler.in_the_model_turn(|| {
                    entered.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(150));
                    order.send("the job started").unwrap();
                })
            })
        };
        is_inside.recv_timeout(Duration::from_secs(5)).unwrap();
        let _speech = scheduler.speech();
        order.send("the recording started").unwrap();
        starter.join().unwrap();
        let order: Vec<&str> = seen.try_iter().collect();
        assert_eq!(order, ["the job started", "the recording started"]);
    }
}
