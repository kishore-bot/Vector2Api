//! The engine side of one instance. One `Core` per instance; its address is the
//! `this` of its host table, and it lives as long as the instance is not freed.
//!
//! - [`callbacks`]: what a module calls through the table.
//! - [`answers`]: the answers of a batch, to whoever waits for each.
//! - [`links`]: the asks of the instance that are open, so they can be cancelled.

mod answers;
mod callbacks;
mod links;

pub(crate) use answers::forward;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use v2_abi::{DoneFn, Head, Host, Use};

use crate::log;
use crate::registry::Registry;
use crate::slab::Slab;
use crate::waiter::{Pending, SendPtr};
use links::Link;

/// Who asked: the instance that gets the answer, and its `done` function.
#[derive(Clone, Copy)]
pub(crate) struct Owner {
    pub instance: SendPtr,
    pub done: DoneFn,
}

pub(crate) struct Core {
    name: String,
    /// The place of the module in the providers of the registry.
    index: u32,
    host: Host,
    /// What `host.uses` points at. Never changed, so the pointer stays right.
    _uses: Box<[Use]>,
    tickets: Mutex<Slab<Pending>>,
    pub(crate) registry: Arc<Registry>,
    owner: OnceLock<Owner>,
    unknown_seen: AtomicBool,
    /// Asks this instance made that have no answer passed on yet. Its free waits
    /// for them, because each one still calls back into this instance.
    asks: AtomicUsize,
    /// Asks that may be cancelled, by the ticket this instance gave the module.
    links: Mutex<HashMap<u64, Link>>,
}

impl Core {
    /// `calls` is the most calls of this instance that run at once. `uses` are
    /// the services of its module.toml, as found at startup.
    pub(crate) fn new(name: &str, index: usize, registry: Arc<Registry>, calls: usize, uses: Vec<Use>) -> Arc<Self> {
        let uses = uses.into_boxed_slice();
        Arc::new_cyclic(|weak: &Weak<Self>| Self {
            name: name.into(),
            index: index as u32,
            host: Host {
                head: Head::of::<Host>(),
                this: weak.as_ptr().cast_mut().cast::<c_void>(),
                done: callbacks::done,
                log: callbacks::log,
                find: callbacks::find,
                start: callbacks::start,
                cancel: callbacks::cancel,
                uses: uses.as_ptr(),
                uses_len: uses.len(),
                test: if crate::test::testing() { &raw const crate::test::SHARED } else { std::ptr::null() },
            },
            _uses: uses,
            tickets: Mutex::new(Slab::new(calls)),
            registry,
            owner: OnceLock::new(),
            unknown_seen: AtomicBool::new(false),
            asks: AtomicUsize::new(0),
            links: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn index(&self) -> u32 {
        self.index
    }

    pub(crate) fn host(&self) -> *const Host {
        &raw const self.host
    }

    fn lock(&self) -> MutexGuard<'_, Slab<Pending>> {
        self.tickets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn insert(&self, pending: Pending) -> Option<u64> {
        self.lock().insert(pending)
    }

    /// A ticket for a flow. The flows have limits of their own, and a close must
    /// never be refused.
    pub(crate) fn insert_over(&self, pending: Pending) -> u64 {
        self.lock().insert_over(pending)
    }

    pub(crate) fn remove(&self, ticket: u64) -> Option<Pending> {
        self.lock().remove(ticket)
    }

    /// The caller went away: the answer is dropped when it comes. Only a ticket
    /// that still waits changes; a finished one is left alone.
    /// Returns true when the ticket was still waiting.
    pub(crate) fn abandon(&self, ticket: u64) -> bool {
        if let Some(pending @ Pending::Waiting(_)) = self.lock().get_mut(ticket) {
            *pending = Pending::Abandoned;
            return true;
        }
        false
    }

    /// Sets the owner as soon as `open` gave the pointer, so a module that asks
    /// while it opens is not refused.
    pub(crate) fn set_owner(&self, owner: Owner) {
        let _ = self.owner.set(owner);
    }

    /// The owner, waiting a short time when `open` has not returned yet. A module
    /// that is faster than that is refused.
    pub(crate) fn owner_wait(&self) -> Option<Owner> {
        let limit = Instant::now() + Duration::from_millis(100);
        loop {
            if let Some(owner) = self.owner.get() {
                return Some(*owner);
            }
            if Instant::now() >= limit {
                return None;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn log(&self, level: u32, text: &str) {
        log::write(level, &format!("{}: {text}", self.name));
    }

    /// Counts an ask that this instance made, before its answer can come back.
    pub(crate) fn asks_begin(&self) {
        self.asks.fetch_add(1, Relaxed);
    }

    /// An ask ended: its answer was passed on, or it never started.
    pub(crate) fn asks_end(&self) {
        self.asks.fetch_sub(1, Release);
    }

    /// Waits until no ask of this instance is open. False when `limit` passed first.
    pub(crate) fn asks_drained(&self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while self.asks.load(Acquire) > 0 {
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }
}
