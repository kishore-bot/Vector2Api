//! The saves that run at once: each has a thread of its own, so there is a bound
//! of them. One more waits here, without a thread, and leaves when it is
//! cancelled. A save never waits for a second place while it has one.

use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Job = Box<dyn FnOnce() + Send>;

struct State {
    running: usize,
    waiting: VecDeque<(Arc<AtomicBool>, Job)>,
}

pub(super) struct Queue {
    state: Mutex<State>,
    most: usize,
    most_waiting: usize,
}

/// Why a save is not taken.
#[derive(Debug)]
pub(super) enum Refused {
    Full,
    NoThread(std::io::Error),
}

impl Queue {
    pub(super) const fn new(most: usize, most_waiting: usize) -> Self {
        let state = State { running: 0, waiting: VecDeque::new() };
        Self { state: Mutex::new(state), most, most_waiting }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `job` on a thread, now or when a place is free. `stop` names it, for
    /// [`Queue::leave`].
    pub(super) fn run(&'static self, stop: Arc<AtomicBool>, job: impl FnOnce() + Send + 'static) -> Result<(), Refused> {
        let mut state = self.lock();
        if state.running >= self.most {
            if state.waiting.len() >= self.most_waiting {
                return Err(Refused::Full);
            }
            state.waiting.push_back((stop, Box::new(job)));
            return Ok(());
        }
        // Under the lock: while a place is free, nothing waits.
        let thread = std::thread::Builder::new().name("v2-upload".into());
        thread.spawn(move || self.work(Box::new(job))).map_err(Refused::NoThread)?;
        state.running += 1;
        Ok(())
    }

    /// The thread of one place: its job, then those that wait.
    fn work(&self, mut job: Job) {
        loop {
            // A job that breaks does not take the place with it.
            let _ = panic::catch_unwind(AssertUnwindSafe(job));
            let mut state = self.lock();
            let Some((_, next)) = state.waiting.pop_front() else {
                state.running -= 1;
                return;
            };
            drop(state);
            job = next;
        }
    }

    /// A cancelled job that still waits is thrown away.
    pub(super) fn leave(&self, stop: &Arc<AtomicBool>) {
        let gone = {
            let mut state = self.lock();
            let at = state.waiting.iter().position(|(one, _)| Arc::ptr_eq(one, stop));
            at.and_then(|at| state.waiting.remove(at))
        };
        // After the lock: what the job holds has work of its own to end.
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn soon(what: impl Fn() -> bool) -> bool {
        (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(2));
            what()
        })
    }

    #[test]
    fn a_bound_of_saves_runs_and_the_rest_waits_or_leaves() {
        static QUEUE: Queue = Queue::new(2, 3);
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        static ENDED: AtomicUsize = AtomicUsize::new(0);
        let mut gates = Vec::new();
        let mut stops = Vec::new();
        for n in 0..5 {
            let (open, gate) = mpsc::channel::<()>();
            let stop = Arc::new(AtomicBool::new(false));
            QUEUE
                .run(stop.clone(), move || {
                    STARTED.fetch_add(1, SeqCst);
                    let _ = gate.recv();
                    ENDED.fetch_add(1, SeqCst);
                    // A save that fails badly gives its place back too.
                    assert!(n != 1, "the second one breaks");
                })
                .expect("taken");
            gates.push(open);
            stops.push(stop);
        }
        assert!(soon(|| STARTED.load(SeqCst) == 2));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(STARTED.load(SeqCst), 2, "the others wait");
        assert!(matches!(QUEUE.run(Arc::default(), || {}), Err(Refused::Full)));
        // The third is cancelled while it waits: it never runs.
        QUEUE.leave(&stops[2]);
        drop(gates);
        assert!(soon(|| ENDED.load(SeqCst) == 4));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!((STARTED.load(SeqCst), ENDED.load(SeqCst)), (4, 4));
        // Every place is free again.
        let (said, heard) = mpsc::channel();
        QUEUE.run(Arc::default(), move || said.send(()).expect("heard")).expect("taken");
        heard.recv_timeout(Duration::from_secs(1)).expect("it ran");
    }
}
