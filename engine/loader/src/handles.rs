//! Handles of the requests that modules serve. A module gets a handle for the
//! caller of its request, and a door of the engine checks the handle before it
//! acts for that caller. A handle lives until its request ends (a stream: until it
//! ends or is closed). It is stale-safe: a number of a finished request never fits
//! a new one, because the slot carries a generation. A handle never leaves the
//! process: not to a client, not into a log.

use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use crate::doors::Switch;
use crate::slab::Slab;

/// The most requests with a handle at once in one worker.
const LIMIT: usize = 1 << 16;

/// The caller of a request, as the engine verified it, and how far it has gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    /// The caller as the engine verified it: its position in the known callers.
    /// Opaque; the engine looks the caller up by this number, never by tenant and
    /// user, because two tokens can share those.
    pub caller: u32,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
    /// How many module calls lead to this one. A door refuses a circle that is too deep.
    pub depth: u8,
    /// When the request must end. None: it ends when it is closed.
    pub until: Option<Instant>,
}

struct Entry {
    holder: Holder,
    /// The calls into the app that run for this request. They end with it. A call
    /// that has finished is gone and is dropped from here at the next one.
    calls: Vec<Weak<Switch>>,
}

static HANDLES: Mutex<Slab<Entry>> = Mutex::new(Slab::new(LIMIT));

fn table() -> std::sync::MutexGuard<'static, Slab<Entry>> {
    HANDLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Gives a handle for `holder`, or `None` when the worker has no room left.
#[must_use]
pub fn open(holder: Holder) -> Option<u64> {
    table().insert(Entry {
        holder,
        calls: Vec::new(),
    })
}

/// Ends the handle, and the calls into the app that run for it. A handle that is
/// unknown or already ended does nothing.
pub fn close(handle: u64) {
    let ended = table().remove(handle);
    // Not locked: cancelling answers into a module.
    for call in ended.into_iter().flat_map(|entry| entry.calls) {
        if let Some(call) = call.upgrade() {
            call.cancel();
        }
    }
}

/// Makes `call` end with the request of `handle`. False when the handle is dead.
#[must_use]
pub fn attach(handle: u64, call: &Arc<Switch>) -> bool {
    let mut table = table();
    let Some(entry) = table.get_mut(handle) else {
        return false;
    };
    entry.calls.retain(|one| one.strong_count() > 0);
    entry.calls.push(Arc::downgrade(call));
    true
}

/// The caller of a live handle, copied out so the lock is not held while it is used.
#[must_use]
pub fn holder(handle: u64) -> Option<Holder> {
    table().get(handle).map(|entry| entry.holder.clone())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    use super::{Holder, attach, close, holder, open};
    use crate::doors::Switch;

    fn one() -> Holder {
        Holder {
            caller: 0,
            tenant: "t".into(),
            user: "u".into(),
            permissions: Vec::new(),
            depth: 0,
            until: None,
        }
    }

    #[test]
    fn closing_a_handle_ends_the_calls_that_run_for_it() {
        let handle = open(one()).expect("room");
        let call = Switch::new();
        let ended = Arc::new(AtomicBool::new(false));
        let seen = ended.clone();
        assert!(attach(handle, &call));
        close(handle);
        // The cancel came before the arm, so the action runs at once.
        call.arm(move || seen.store(true, Relaxed));
        assert!(ended.load(Relaxed));
        assert!(!attach(handle, &call), "a dead handle takes no call");
    }

    #[test]
    fn a_closed_handle_is_dead_and_its_slot_is_new_again() {
        let first = open(one()).expect("room");
        assert_eq!(holder(first).map(|h| h.tenant), Some("t".into()));
        close(first);
        assert_eq!(holder(first), None);
        let second = open(one()).expect("room");
        assert_ne!(first, second);
        assert_eq!(holder(first), None, "an old number never fits a new request");
        close(second);
    }
}
