//! The host table of one instance: what a module calls to answer, log, find a
//! service and ask another module. One `Core` per instance; its address is the
//! `this` of the table, and it lives as long as the instance is not freed.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use v2_abi::{Answer, Cell, Done, DoneFn, FAILED, Head, Host, LATER, NOT_FOUND, NOW, Text, level};

use crate::answer::{CallError, Kind, failure};
use crate::instance::Started;
use crate::log;
use crate::registry::Registry;
use crate::slab::Slab;
use crate::waiter::{Pending, SendPtr, Waiter};

/// Who asked: the instance that gets the answer, and its `done` function.
#[derive(Clone, Copy)]
pub(crate) struct Owner {
    pub instance: SendPtr,
    pub done: DoneFn,
}

pub(crate) struct Core {
    name: String,
    host: Host,
    tickets: Mutex<Slab<Pending>>,
    pub(crate) registry: Arc<Registry>,
    owner: OnceLock<Owner>,
    unknown_seen: AtomicBool,
    /// Asks this instance made that have no answer passed on yet. Its free waits
    /// for them, because each one still calls back into this instance.
    asks: AtomicUsize,
}

/// What came back for a batch, worked out under the lock and done after it.
enum Delivery {
    Wait(Waiter, Answer),
    Drop(Answer),
    Forward(Pending, Done),
}

impl Core {
    /// `calls` is the most calls of this instance that run at once.
    pub(crate) fn new(name: &str, registry: Arc<Registry>, calls: usize) -> Arc<Self> {
        Arc::new_cyclic(|weak: &Weak<Self>| Self {
            name: name.into(),
            host: Host {
                head: Head::of::<Host>(),
                this: weak.as_ptr().cast_mut().cast::<c_void>(),
                done: host_done,
                log: host_log,
                find: host_find,
                start: host_start,
                cancel: host_cancel,
            },
            tickets: Mutex::new(Slab::new(calls)),
            registry,
            owner: OnceLock::new(),
            unknown_seen: AtomicBool::new(false),
            asks: AtomicUsize::new(0),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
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

    pub(crate) fn remove(&self, ticket: u64) -> Option<Pending> {
        self.lock().remove(ticket)
    }

    /// The caller went away: the answer is dropped when it comes. Only a ticket
    /// that still waits changes; a finished one is left alone.
    pub(crate) fn abandon(&self, ticket: u64) {
        if let Some(pending @ Pending::Waiting(_)) = self.lock().get_mut(ticket) {
            *pending = Pending::Abandoned;
        }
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

    /// Takes a batch of answers. Each ticket is looked up once. A ticket that is
    /// unknown, late or repeated is dropped, and logged once.
    fn receive(&self, batch: Vec<Done>) {
        let mut work = Vec::with_capacity(batch.len());
        let mut unknown = false;
        {
            let mut tickets = self.lock();
            for done in batch {
                match tickets.remove(done.ticket) {
                    Some(Pending::Waiting(waiter)) => work.push(Delivery::Wait(waiter, done.answer)),
                    Some(Pending::Abandoned) => work.push(Delivery::Drop(done.answer)),
                    Some(forward @ Pending::Forward { .. }) => work.push(Delivery::Forward(forward, done)),
                    None => {
                        unknown = true;
                        work.push(Delivery::Drop(done.answer));
                    }
                }
            }
        }
        if unknown && !self.unknown_seen.swap(true, Relaxed) {
            self.log(level::WARN, "answered a ticket that is unknown or finished; ignored");
        }
        // No lock is held here: answers may free memory of a module, and a
        // forwarded answer calls into another module.
        for delivery in work {
            match delivery {
                Delivery::Wait(waiter, answer) => waiter.deliver(answer),
                Delivery::Drop(answer) => drop(answer),
                Delivery::Forward(Pending::Forward { to, done, ticket, asker }, item) => {
                    let mut item = ManuallyDrop::new(Done { ticket, answer: item.answer });
                    // SAFETY: the asker is alive, because its free waits for this ask. The
                    // receiver moves the item out, so it is not dropped here.
                    unsafe { done(to.0, ptr::from_mut(&mut *item), 1) };
                    // SAFETY: as above; the asker is alive until this count ends.
                    unsafe { &*asker.0.cast::<Core>() }.asks_end();
                }
                Delivery::Forward(..) => {}
            }
        }
    }
}

/// Runs a callback of the host table. A panic of the engine becomes `fallback`
/// and a log line, never an unwind across C.
fn guarded<R>(core: &Core, fallback: R, body: impl FnOnce() -> R) -> R {
    match panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(_) => {
            core.log(level::ERROR, "the engine failed inside a call from the module; it was refused");
            fallback
        }
    }
}

/// Reads a text of a module. Broken UTF-8 gives `None`, so it never becomes bytes.
///
/// # Safety
/// The text is valid for the call.
unsafe fn text_of<'a>(text: Text) -> Option<&'a str> {
    // SAFETY: promised by the caller.
    unsafe { text.get() }
}

unsafe extern "C" fn host_done(this: *mut c_void, items: *mut Done, len: usize) {
    if items.is_null() || len == 0 {
        return;
    }
    // SAFETY: `this` is a `Core` (its host table).
    let core = unsafe { &*this.cast::<Core>() };
    // SAFETY: the sender promises `len` items at `items`, and gives them away.
    let batch: Vec<Done> = (0..len).map(|at| unsafe { ptr::read(items.add(at)) }).collect();
    guarded(core, (), || core.receive(batch));
}

unsafe extern "C" fn host_log(this: *mut c_void, level: u32, message: Text) {
    // SAFETY: `this` is a `Core`; the text is valid for the call.
    let core = unsafe { &*this.cast::<Core>() };
    guarded(core, (), || {
        let text = unsafe { text_of(message) }.unwrap_or("(text that is not UTF-8)");
        core.log(level, text);
    });
}

unsafe extern "C" fn host_find(this: *mut c_void, service: Text, entry: Text) -> u32 {
    // SAFETY: `this` is a `Core`; the texts are valid for the call.
    let core = unsafe { &*this.cast::<Core>() };
    guarded(core, NOT_FOUND, || {
        let (Some(service), Some(entry)) = (unsafe { text_of(service) }, unsafe { text_of(entry) }) else {
            core.log(level::ERROR, "asked for a service with a text that is not UTF-8");
            return NOT_FOUND;
        };
        let found = core.registry.find(service, entry);
        if let Some(problem) = core.registry.take_error() {
            core.log(level::ERROR, &problem);
        }
        found
    })
}

/// The ask of a module for another one: counts it, and starts the service.
fn ask(asker: &Core, target: u32, ticket: u64, args: *const Cell<'_>) -> Result<Started, CallError> {
    let Some(owner) = asker.owner_wait() else {
        return Err(CallError {
            kind: Kind::Failed,
            code: "not-open".into(),
            message: format!("{} asks before it is open. Ask after open returns.", asker.name()),
        });
    };
    asker.asks_begin();
    match crate::set::route_forward(&asker.registry, target, owner, ticket, args, asker) {
        Ok(Started::Later(ticket)) => Ok(Started::Later(ticket)),
        Ok(Started::Now(answer, pending)) => {
            asker.asks_end();
            Ok(Started::Now(answer, pending))
        }
        Err(error) => {
            asker.asks_end();
            Err(error)
        }
    }
}

unsafe extern "C" fn host_start(this: *mut c_void, target: u32, args: *const Cell<'_>, ticket: u64, out: *mut Answer) -> u32 {
    // SAFETY: `this` is a `Core`, and `out` has room for one answer.
    let asker = unsafe { &*this.cast::<Core>() };
    let answer = guarded(asker, Some(failure(FAILED, "engine", "the engine failed; see the log")), || {
        match ask(asker, target, ticket, args) {
            Ok(Started::Later(_)) => None,
            Ok(Started::Now(answer, _)) => Some(answer),
            Err(error) => Some(failure(FAILED, &error.code, &error.message)),
        }
    });
    match answer {
        None => LATER,
        Some(answer) => {
            // SAFETY: the asker gave room for one answer, and nothing was written there yet.
            unsafe { ptr::write(out, answer) };
            NOW
        }
    }
}

/// A hint, as the contract says: the answer still comes. Cancelling an ask of
/// another module is not sent on, because the other module finishes on its own.
unsafe extern "C" fn host_cancel(_this: *mut c_void, _ticket: u64) {}
