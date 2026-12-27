//! The flows that the engine itself gives (`engine.open/1`). They have numbers,
//! owners and an end like the flows of modules; only the block is made by the
//! engine, and closing one drops it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use v2_abi::{Answer, Cell, FAILED, FLOW_TAG, OK, REFUSED};

use super::next::{Asked, To, settle};
use super::{By, Entry, sweep, table::Place};
use crate::answer::failure;
use crate::doors::{DoorFlow, FlowDone, OPEN, Switch};
use crate::host::Core;
use crate::instance::Started;
use crate::owned::{Owned, cell_answer};
use crate::registry::Registry;

struct One {
    flow: Arc<dyn DoorFlow>,
    switch: Arc<Switch>,
}

/// The open flows of the engine, by their own number.
#[derive(Default)]
pub(super) struct Given {
    open: Mutex<HashMap<i64, One>>,
    last: AtomicI64,
    /// Their places: a limit of their own, so they take none of a module.
    count: Arc<AtomicUsize>,
}

impl Given {
    fn lock(&self) -> MutexGuard<'_, HashMap<i64, One>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends a flow. It is dropped after the lock.
    pub(super) fn close(&self, own: i64) {
        let gone = self.lock().remove(&own);
        if let Some(one) = gone {
            one.switch.cancel();
        }
    }
}

/// `engine.open/1` of a module. It answers at once, like every flow that opens.
pub(crate) fn ask_engine(asker: &Core, args: *const Cell<'_>) -> Started {
    // SAFETY: the arguments belong to the asking module, valid until its `start`
    // returns, on the thread that runs this. The host copies what it keeps.
    let Some(args) = (unsafe { args.as_ref() }) else {
        return Started::Now(failure(FAILED, "args", "a module asked with no arguments"), None);
    };
    let answer = match open(&asker.registry, args, By::Module(asker.index())) {
        Ok(number) => {
            let value = vec![Owned::Text(FLOW_TAG.into()), Owned::Int(number as i64)];
            cell_answer(OK, Owned::List(value))
        }
        Err(refusal) => refusal,
    };
    Started::Now(answer, None)
}

fn full() -> Answer {
    failure(REFUSED, "E_UNAVAILABLE", "too many flows are open, try again later")
}

fn open(registry: &Arc<Registry>, args: &Cell<'_>, by: By) -> Result<u64, Answer> {
    let given = &registry.flows.engine;
    let place = Place::take(&given.count).ok_or_else(full)?;
    let doors = registry.doors.get();
    let doors = doors.ok_or_else(|| failure(FAILED, "unavailable", "the engine services are not ready yet"))?;
    let switch = Switch::new();
    let flow = doors.open(args, &switch)?;
    let own = given.last.fetch_add(1, Relaxed) + 1;
    given.lock().insert(own, One { flow, switch });
    let entry = Entry {
        source: OPEN,
        // No module has this place, so the close of one never takes these as given by it.
        provider: u32::MAX,
        number: own,
        by,
        tenant: None,
        asking: false,
        live: false,
        used: Instant::now(),
        _place: place,
    };
    sweep::watch(registry);
    registry.flows.table().insert(entry).map_err(|_| {
        given.close(own);
        full()
    })
}

/// Asks an engine flow for a block. The answer comes later, or at once through `to`.
pub(super) fn send(registry: &Arc<Registry>, number: u64, own: i64, max: i64, to: To) -> Asked {
    let flow = registry.flows.engine.lock().get(&own).map(|one| one.flow.clone());
    let Some(flow) = flow else {
        let gone = failure(REFUSED, "E_NOT_FOUND", "no such flow: it has ended, failed or was closed");
        settle(registry, number, &gone);
        return Asked::Now(gone);
    };
    let held = registry.clone();
    let done = FlowDone::new(move |answer| {
        // The table first, so the next ask of the reader is let in.
        settle(&held, number, &answer);
        // A flow that is over is dropped here, with what it holds.
        if ends(&answer) {
            held.flows.engine.close(own);
        }
        to.deliver(answer);
    });
    flow.next(usize::try_from(max).unwrap_or(1), done);
    // No ticket: a cancel of the ask only waits for the close of the flow.
    Asked::Later(0)
}

/// As `settle` reads it: a block that says more may come, or a cancel, goes on.
fn ends(answer: &Answer) -> bool {
    match answer.status {
        OK => !matches!(answer.cell(), v2_abi::Value::List([_, ended]) if matches!(ended.get(), v2_abi::Value::Bool(false))),
        v2_abi::CANCELLED => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use v2_abi::CANCELLED;

    use super::*;
    use crate::doors::{Completer, Doors};
    use crate::flows::next::{begin, close};
    use crate::waiter::Completion;

    #[derive(Default)]
    struct Seen {
        dropped: AtomicBool,
        /// The next block says this is the end; else it waits.
        ends: AtomicBool,
    }

    struct Fake {
        seen: Arc<Seen>,
        waiting: Mutex<Option<FlowDone>>,
    }

    impl DoorFlow for Fake {
        fn next(&self, _max: usize, done: FlowDone) {
            if self.seen.ends.load(SeqCst) {
                let block = vec![Owned::List(Vec::new()), Owned::Bool(true)];
                done.answer(cell_answer(OK, Owned::List(block)));
            } else {
                *self.waiting.lock().unwrap() = Some(done);
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.seen.dropped.store(true, SeqCst);
        }
    }

    struct Host(Arc<Seen>);

    impl Doors for Host {
        fn open(&self, _: &Cell<'_>, _: &Arc<Switch>) -> Result<Arc<dyn DoorFlow>, Answer> {
            Ok(Arc::new(Fake { seen: self.0.clone(), waiting: Mutex::default() }))
        }

        fn start(&self, _: &str, _: &'static str, _: &Cell<'_>, _: &Arc<Switch>, _: Completer) {}
    }

    fn set() -> (Arc<Registry>, Arc<Seen>) {
        let registry = Arc::new(Registry::new(Vec::new(), Vec::new()));
        let seen = Arc::new(Seen::default());
        assert!(registry.doors.set(Arc::new(Host(seen.clone()))).is_ok());
        (registry, seen)
    }

    fn ask(registry: &Arc<Registry>, number: u64, by: By) -> Option<Arc<Completion>> {
        let (source, own) = begin(registry, number, by).ok()?;
        assert_eq!(source, OPEN);
        let slot = Completion::new();
        send(registry, number, own, 8, To::Engine(slot.clone()));
        Some(slot)
    }

    #[test]
    fn only_the_owner_reads_and_closes_and_a_close_answers_the_ask_that_waits() {
        let (registry, seen) = set();
        let number = open(&registry, &Cell::NULL, By::Module(1)).unwrap_or_else(|_| panic!("open"));
        assert!(ask(&registry, number, By::Module(2)).is_none());
        close(&registry, number, By::Module(2));
        assert!(!seen.dropped.load(SeqCst));
        let slot = ask(&registry, number, By::Module(1)).expect("the owner");
        close(&registry, number, By::Module(1));
        assert!(seen.dropped.load(SeqCst));
        let answer = slot.wait(None).expect("an answer");
        assert_eq!(answer.status, CANCELLED);
        assert!(ask(&registry, number, By::Module(1)).is_none());
        registry.flows.stop();
    }

    #[test]
    fn a_flow_that_ended_gives_its_place_back() {
        let (registry, seen) = set();
        seen.ends.store(true, SeqCst);
        let number = open(&registry, &Cell::NULL, By::Module(1)).unwrap_or_else(|_| panic!("open"));
        assert_eq!(registry.flows.engine.count.load(Relaxed), 1);
        let slot = ask(&registry, number, By::Module(1)).expect("the owner");
        assert_eq!(slot.wait(None).map(|answer| answer.status), Some(OK));
        assert!(seen.dropped.load(SeqCst));
        assert_eq!(registry.flows.engine.count.load(Relaxed), 0);
        assert!(ask(&registry, number, By::Module(1)).is_none());
        registry.flows.stop();
    }
}
