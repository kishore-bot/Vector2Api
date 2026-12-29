//! What a ticket waits for. An engine thread waits on a [`Completion`]; Python
//! gets a callback that puts the answer on its own queue.

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::Waker;
use std::time::{Duration, Instant};

use v2_abi::{Answer, DoneFn};

use crate::flows::To;

/// A raw pointer that is only read by the side that owns it.
#[derive(Clone, Copy)]
pub(crate) struct SendPtr(pub *mut c_void);

// The pointer is handed between the engine and modules; both promise to use it
// only as the contract says.
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

/// One answer, waited for by one thread or by a future.
#[derive(Default)]
pub(crate) struct Completion {
    state: Mutex<Slot>,
    ready: Condvar,
}

#[derive(Default)]
struct Slot {
    answer: Option<Answer>,
    waker: Option<Waker>,
    /// A thread sleeps in `wait`. Without one there is no system call to wake it.
    sleeping: bool,
}

impl Completion {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores the answer, and wakes the thread or the future that waits.
    pub(crate) fn fulfil(&self, answer: Answer) {
        let (waker, sleeping) = {
            let mut slot = self.lock();
            slot.answer = Some(answer);
            (slot.waker.take(), slot.sleeping)
        };
        if sleeping {
            self.ready.notify_all();
        }
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Takes the answer, or keeps the waker for the next answer.
    pub(crate) fn poll(&self, waker: &Waker) -> Option<Answer> {
        let mut slot = self.lock();
        if let Some(answer) = slot.answer.take() {
            return Some(answer);
        }
        let old = match &slot.waker {
            Some(kept) if kept.will_wake(waker) => None,
            _ => slot.waker.replace(waker.clone()),
        };
        // The drop of a waker is code of somebody else, so not under the lock.
        drop(slot);
        drop(old);
        None
    }

    /// Waits for the answer. `None` when `limit` passed first.
    pub(crate) fn wait(&self, limit: Option<Duration>) -> Option<Answer> {
        let until = limit.map(|limit| Instant::now() + limit);
        let mut slot = self.lock();
        slot.sleeping = true;
        loop {
            if let Some(answer) = slot.answer.take() {
                return Some(answer);
            }
            slot = match until {
                None => self
                    .ready
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(until) => {
                    let left = until.checked_duration_since(Instant::now())?;
                    self.ready
                        .wait_timeout(slot, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

/// Where the answer of a ticket goes.
pub(crate) enum Waiter {
    Completion(Arc<Completion>),
    Callback(Box<dyn FnOnce(Answer) + Send>),
}

impl Waiter {
    pub(crate) fn deliver(self, answer: Answer) {
        match self {
            Self::Completion(completion) => completion.fulfil(answer),
            Self::Callback(callback) => callback(answer),
        }
    }
}

/// What a ticket of this engine waits for.
pub(crate) enum Pending {
    /// Someone in the engine waits for it.
    Waiting(Waiter),
    /// The caller went away. The answer still comes, and is dropped.
    Abandoned,
    /// A module asked another one. The answer goes on to the asker.
    Forward {
        to: SendPtr,
        done: DoneFn,
        ticket: u64,
        /// The asking `Core`. It counts this ask until the answer was passed on.
        asker: SendPtr,
    },
    /// An ask for the items of the flow with this number of the engine.
    Next { flow: u64, to: To },
}
