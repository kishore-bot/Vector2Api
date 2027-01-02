//! The saves that run at once: each has a thread of its own, so there is a bound
//! of them, and a lower one for each tenant, so that one tenant never holds all
//! places. One more waits here, without a thread, and leaves when it is
//! cancelled. A save never waits for a second place while it has one.

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

type Job = Box<dyn FnOnce() + Send>;

struct Waiting {
    tenant: String,
    stop: Arc<AtomicBool>,
    job: Job,
}

#[derive(Default)]
struct State {
    running: usize,
    /// The running ones of each tenant that has one.
    tenants: HashMap<String, usize>,
    waiting: VecDeque<Waiting>,
}

pub(super) struct Queue {
    state: LazyLock<Mutex<State>>,
    most: usize,
    of_tenant: usize,
    most_waiting: usize,
}

/// Why a save is not taken.
#[derive(Debug)]
pub(super) enum Refused {
    Full,
    NoThread(std::io::Error),
}

impl Queue {
    pub(super) const fn new(most: usize, of_tenant: usize, most_waiting: usize) -> Self {
        let state = LazyLock::new(Mutex::default as fn() -> Mutex<State>);
        Self { state, most, of_tenant, most_waiting }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn room(&self, state: &State, tenant: &str) -> bool {
        state.running < self.most && state.tenants.get(tenant).copied().unwrap_or(0) < self.of_tenant
    }

    /// Runs `job` of `tenant` on a thread, now or when a place is free. `stop`
    /// names it, for [`Queue::leave`].
    pub(super) fn run(
        &'static self,
        tenant: &str,
        stop: Arc<AtomicBool>,
        job: impl FnOnce() + Send + 'static,
    ) -> Result<(), Refused> {
        let mut state = self.lock();
        let waiting = Waiting { tenant: tenant.to_owned(), stop, job: Box::new(job) };
        // Under the lock: what waits has no room, so it is not passed by.
        if !self.room(&state, tenant) {
            if state.waiting.len() >= self.most_waiting {
                return Err(Refused::Full);
            }
            state.waiting.push_back(waiting);
            return Ok(());
        }
        let thread = std::thread::Builder::new().name("v2-upload".into());
        thread.spawn(move || self.work(waiting)).map_err(Refused::NoThread)?;
        state.running += 1;
        *state.tenants.entry(tenant.to_owned()).or_default() += 1;
        Ok(())
    }

    /// The thread of one place: its job, then those that wait and have room.
    fn work(&self, mut one: Waiting) {
        loop {
            // A job that breaks does not take the place with it.
            let _ = panic::catch_unwind(AssertUnwindSafe(one.job));
            let mut state = self.lock();
            state.running -= 1;
            if let Some(count) = state.tenants.get_mut(&one.tenant) {
                *count -= 1;
                if *count == 0 {
                    state.tenants.remove(&one.tenant);
                }
            }
            let at = state.waiting.iter().position(|next| self.room(&state, &next.tenant));
            let Some(next) = at.and_then(|at| state.waiting.remove(at)) else {
                return;
            };
            state.running += 1;
            *state.tenants.entry(next.tenant.clone()).or_default() += 1;
            drop(state);
            one = next;
        }
    }

    /// A cancelled job that still waits is thrown away.
    pub(super) fn leave(&self, stop: &Arc<AtomicBool>) {
        let gone = {
            let mut state = self.lock();
            let at = state.waiting.iter().position(|one| Arc::ptr_eq(&one.stop, stop));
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
        static QUEUE: Queue = Queue::new(2, 2, 3);
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        static ENDED: AtomicUsize = AtomicUsize::new(0);
        let mut gates = Vec::new();
        let mut stops = Vec::new();
        for n in 0..5 {
            let (open, gate) = mpsc::channel::<()>();
            let stop = Arc::new(AtomicBool::new(false));
            QUEUE
                .run("a", stop.clone(), move || {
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
        assert!(matches!(QUEUE.run("a", Arc::default(), || {}), Err(Refused::Full)));
        // The third is cancelled while it waits: it never runs.
        QUEUE.leave(&stops[2]);
        drop(gates);
        assert!(soon(|| ENDED.load(SeqCst) == 4));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!((STARTED.load(SeqCst), ENDED.load(SeqCst)), (4, 4));
        // Every place is free again.
        let (said, heard) = mpsc::channel();
        QUEUE.run("a", Arc::default(), move || said.send(()).expect("heard")).expect("taken");
        heard.recv_timeout(Duration::from_secs(1)).expect("it ran");
    }

    #[test]
    fn one_tenant_does_not_hold_every_place() {
        static QUEUE: Queue = Queue::new(3, 2, 8);
        let (said, heard) = mpsc::channel();
        let mut gates = Vec::new();
        for (n, tenant) in ["a", "a", "a", "b", "b"].into_iter().enumerate() {
            let (open, gate) = mpsc::channel::<()>();
            let said = said.clone();
            QUEUE
                .run(tenant, Arc::default(), move || {
                    said.send(n).expect("heard");
                    let _ = gate.recv();
                })
                .expect("taken");
            gates.push(open);
        }
        let next = || heard.recv_timeout(Duration::from_secs(1)).expect("one starts");
        let mut first = [next(), next(), next()];
        first.sort_unstable();
        assert_eq!(first, [0, 1, 3], "the third of a waits, the first of b does not");
        assert!(heard.recv_timeout(Duration::from_millis(20)).is_err());
        // A place of b goes to b: a has its two.
        gates.remove(3).send(()).expect("ends");
        assert_eq!(next(), 4);
        gates.remove(0).send(()).expect("ends");
        assert_eq!(next(), 2);
    }
}
