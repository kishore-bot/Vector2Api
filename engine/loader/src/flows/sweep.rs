//! Closes the flows that nobody asks for. One thread for each set, started with
//! its first flow, so an app without flows has none.

use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use v2_abi::level;

use super::next::tell_closed;
use crate::log;
use crate::registry::Registry;

/// How often the idle flows are looked for.
const TICK: Duration = Duration::from_secs(10);

/// The flag that ends the thread, and the wake-up for it.
#[derive(Default)]
struct Stop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

#[derive(Default)]
pub(super) struct Sweeper {
    thread: OnceLock<Mutex<Option<JoinHandle<()>>>>,
    stop: Arc<Stop>,
}

impl Sweeper {
    /// Ends the thread and waits for it.
    pub(super) fn stop(&self) {
        *self.stop.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.stop.wake.notify_all();
        let thread = self
            .thread
            .get()
            .and_then(|thread| thread.lock().unwrap_or_else(PoisonError::into_inner).take());
        if let Some(thread) = thread {
            // A panic of the watch has been logged by the panic hook already.
            let _ = thread.join();
        }
    }
}

/// Starts the watch of this set, once.
pub(super) fn watch(registry: &Arc<Registry>) {
    let sweeper = &registry.flows.sweeper;
    sweeper.thread.get_or_init(|| {
        let stop = Arc::clone(&sweeper.stop);
        // The thread holds the registry; `stop` at the close of the set ends it.
        let registry = Arc::clone(registry);
        let started = thread::Builder::new()
            .name("v2-flows".into())
            .spawn(move || run(&registry, &stop));
        if let Err(error) = &started {
            log::write(level::ERROR, &format!("idle flows are not closed: no thread ({error})"));
        }
        Mutex::new(started.ok())
    });
}

/// Waits one tick. False when the set closes. The lock is free again on return.
fn tick(stop: &Stop) -> bool {
    let stopped = stop.stopped.lock().unwrap_or_else(PoisonError::into_inner);
    let (stopped, _) = stop
        .wake
        .wait_timeout_while(stopped, TICK, |stopped| !*stopped)
        .unwrap_or_else(PoisonError::into_inner);
    !*stopped
}

fn run(registry: &Registry, stop: &Stop) {
    // `stop` joins this thread, so it returns only after the modules were told.
    while tick(stop) {
        let idle = registry.flows.table().sweep(Instant::now());
        for entry in idle {
            log::write(level::WARN, "a flow that nobody asked for in 300 s was closed");
            tell_closed(registry, entry.source, entry.number);
        }
    }
}
