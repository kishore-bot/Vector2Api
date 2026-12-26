//! Wakers, and what must wait until a lock is free.

use std::task::{Context, Waker};

/// Keeps the newest waker of one waiting side. Returns the old one, for the
/// caller to drop when the lock is free: its drop is code of somebody else.
#[must_use]
pub(crate) fn store(slot: &mut Option<Waker>, cx: &Context<'_>) -> Option<Waker> {
    match slot {
        Some(waker) if waker.will_wake(cx.waker()) => None,
        _ => slot.replace(cx.waker().clone()),
    }
}

/// Wakes outside of a lock: a waker may run code at once.
pub(crate) fn wake(waker: Option<Waker>) {
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// Things taken out under a lock, to be used or dropped after it. No
/// allocation for the usual case of one.
pub(crate) struct Later<A> {
    first: Option<A>,
    rest: Vec<A>,
}

impl<A> Later<A> {
    pub(crate) fn new() -> Self {
        Later {
            first: None,
            rest: Vec::new(),
        }
    }

    /// Room for `more` items at once, so that many wakers cost one allocation.
    pub(crate) fn reserve(&mut self, more: usize) {
        self.rest.reserve(more.saturating_sub(1));
    }

    pub(crate) fn push(&mut self, item: A) {
        match self.first {
            None => self.first = Some(item),
            Some(_) => self.rest.push(item),
        }
    }

    fn take_each(self) -> impl Iterator<Item = A> {
        self.first.into_iter().chain(self.rest)
    }
}

/// The waiting readers that one send or close wakes.
pub(crate) type Wakes = Later<Waker>;

impl Wakes {
    pub(crate) fn wake_all(self) {
        for waker in self.take_each() {
            waker.wake();
        }
    }
}

/// The wakers of many readers. A reader is in `asleep` exactly while it has a
/// waker, so a send costs only the readers that wait, each is woken once until
/// it asks again, and a reader that leaves is taken out at once.
#[derive(Default)]
pub(crate) struct Waiters {
    slots: Vec<Slot>,
    free: Vec<u32>,
    asleep: Vec<u32>,
}

#[derive(Default)]
struct Slot {
    waker: Option<Waker>,
    /// The place in `asleep`, while there is a waker.
    at: u32,
}

impl Waiters {
    pub(crate) fn join(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.slots.push(Slot::default());
            (self.slots.len() - 1) as u32
        })
    }

    #[must_use]
    pub(crate) fn sleep(&mut self, id: u32, cx: &Context<'_>) -> Option<Waker> {
        let slot = &mut self.slots[id as usize];
        if slot.waker.is_none() {
            slot.at = self.asleep.len() as u32;
            self.asleep.push(id);
        }
        store(&mut slot.waker, cx)
    }

    /// Takes a reader out of the waiting ones.
    #[must_use]
    pub(crate) fn rouse(&mut self, id: u32) -> Option<Waker> {
        let slot = &mut self.slots[id as usize];
        let waker = slot.waker.take()?;
        let at = slot.at as usize;
        self.asleep.swap_remove(at);
        if let Some(&moved) = self.asleep.get(at) {
            self.slots[moved as usize].at = at as u32;
        }
        Some(waker)
    }

    #[must_use]
    pub(crate) fn leave(&mut self, id: u32) -> Option<Waker> {
        let waker = self.rouse(id);
        self.free.push(id);
        waker
    }

    pub(crate) fn drain(&mut self, into: &mut Wakes) {
        into.reserve(self.asleep.len());
        for id in self.asleep.drain(..) {
            if let Some(waker) = self.slots[id as usize].waker.take() {
                into.push(waker);
            }
        }
    }
}
