//! Open transactions of the async code: `begin`, `run` and `end` with a number.
//! The lock is only held to look up or change an entry, never across an await.
//! A call that is dropped while it waits gives its place back (see [`Reserved`]
//! and [`Lease`]), so a client that leaves never blocks the table.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::cache::Writes;
use crate::driver::Fault;

/// A transaction with the tables that it wrote. Wherever it ends (a commit, a
/// rollback, a drop), the cache is told by the drop of `writes`.
pub(crate) struct Open<T> {
    pub tx: T,
    pub writes: Writes,
    /// The place in the line of `lock=`, given back after the commit or rollback.
    pub(crate) turn: Option<crate::lock::Turn>,
}

/// The open transactions. Each one has a number, a limit, and an idle time after
/// which it is rolled back.
pub struct Sessions<T> {
    state: Mutex<State<T>>,
    max_open: usize,
    idle: Duration,
}

struct State<T> {
    next: u64,
    /// Begins that are still waiting for the database.
    pending: usize,
    open: HashMap<u64, Entry<T>>,
}

struct Entry<T> {
    /// None while a statement runs on it.
    tx: Option<T>,
    writes: bool,
    /// A statement failed: only the end is left, and it rolls back.
    poisoned: bool,
    /// An end came while a statement ran. The commit flag is kept; the transaction
    /// is rolled back when the statement gives it back, never put back in the table.
    ending: Option<bool>,
    last: Instant,
}

/// A place for a `begin` that waits for the database. Dropped before it is
/// [`opened`](Reserved::opened) or [`failed`](Reserved::failed), it gives the place back.
pub struct Reserved<'a, T> {
    sessions: &'a Sessions<T>,
    id: u64,
    armed: bool,
}

impl<T> Reserved<'_, T> {
    /// The number of the transaction that is being begun.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The database began it: it is open now.
    pub fn opened(mut self, writes: bool, tx: T) {
        self.armed = false;
        self.sessions.open_reserved(self.id, writes, tx);
    }

    /// The database could not begin it: the place is free again.
    pub fn failed(mut self) {
        self.armed = false;
        self.sessions.release_reserved();
    }
}

impl<T> Drop for Reserved<'_, T> {
    fn drop(&mut self) {
        if self.armed {
            self.sessions.release_reserved();
        }
    }
}

/// A transaction taken out of the table for one statement. Put back with
/// [`Lease::give_back`]. Dropped before that (the call was cancelled), the entry
/// is removed, and the dropped transaction closes its connection: a later call
/// with its number is refused as closed.
pub struct Lease<'a, T> {
    sessions: &'a Sessions<T>,
    id: u64,
    tx: Option<T>,
    done: bool,
}

impl<T> Lease<'_, T> {
    /// The transaction, to run a statement on it.
    ///
    /// # Errors
    /// The transaction is already given back, which cannot happen in a run.
    pub fn tx(&mut self) -> Result<&mut T, Fault> {
        self.tx
            .as_mut()
            .ok_or_else(|| Fault::Broken("the transaction was given back twice".into()))
    }

    /// Puts the transaction back. `poison` marks it as failed. Returns the
    /// transaction when an end came meanwhile: the caller rolls it back.
    #[must_use]
    pub fn give_back(mut self, poison: bool) -> Option<T> {
        self.done = true;
        let tx = self.tx.take()?;
        self.sessions.give_back(self.id, tx, poison)
    }
}

impl<T> Drop for Lease<'_, T> {
    fn drop(&mut self) {
        if !self.done {
            self.sessions.forget(self.id);
        }
    }
}

impl<T> Sessions<T> {
    #[must_use]
    pub fn new(max_open: usize, idle: Duration) -> Self {
        Self {
            state: Mutex::new(State {
                next: 0,
                pending: 0,
                open: HashMap::new(),
            }),
            max_open,
            idle,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for a new transaction, if the limit allows one more.
    ///
    /// # Errors
    /// The limit of open transactions is reached.
    pub fn reserve(&self) -> Result<Reserved<'_, T>, Fault> {
        let mut state = self.lock();
        if state.open.len() + state.pending >= self.max_open {
            return Err(Fault::Unavailable(
                "too many open transactions; end some, or raise the limit".into(),
            ));
        }
        state.pending += 1;
        state.next += 1;
        let id = state.next;
        Ok(Reserved {
            sessions: self,
            id,
            armed: true,
        })
    }

    fn open_reserved(&self, id: u64, writes: bool, tx: T) {
        let mut state = self.lock();
        state.pending = state.pending.saturating_sub(1);
        state.open.insert(
            id,
            Entry {
                tx: Some(tx),
                writes,
                poisoned: false,
                ending: None,
                last: Instant::now(),
            },
        );
    }

    fn release_reserved(&self) {
        let mut state = self.lock();
        state.pending = state.pending.saturating_sub(1);
    }

    /// Takes the transaction out for one statement. The lease puts it back.
    ///
    /// # Errors
    /// The number is not open, is poisoned or ending, is read-only for a write, or is busy.
    pub fn take(&self, id: u64, needs_writes: bool) -> Result<Lease<'_, T>, Fault> {
        let mut state = self.lock();
        let entry = state.open.get_mut(&id).ok_or(Fault::Closed)?;
        if entry.poisoned || entry.ending.is_some() {
            return Err(Fault::Closed);
        }
        if needs_writes && !entry.writes {
            return Err(Fault::Form(
                "this transaction is read-only; begin it with writes=true".into(),
            ));
        }
        match entry.tx.take() {
            Some(tx) => {
                entry.last = Instant::now();
                Ok(Lease {
                    sessions: self,
                    id,
                    tx: Some(tx),
                    done: false,
                })
            }
            None => Err(Fault::Broken(
                "the transaction is busy with another call; wait for it".into(),
            )),
        }
    }

    /// Removes an entry whose statement was cancelled. Its number is closed after this.
    fn forget(&self, id: u64) {
        self.lock().open.remove(&id);
    }

    /// Puts the transaction back after a statement. `poison` marks it as failed.
    /// When an end came meanwhile, the entry is removed and the transaction is
    /// returned for a rollback.
    fn give_back(&self, id: u64, tx: T, poison: bool) -> Option<T> {
        let mut state = self.lock();
        let ending = state.open.get(&id)?.ending.is_some();
        if ending {
            state.open.remove(&id);
            return Some(tx);
        }
        if let Some(entry) = state.open.get_mut(&id) {
            entry.tx = Some(tx);
            entry.poisoned |= poison;
            entry.last = Instant::now();
        }
        None
    }

    /// Ends the transaction. `Some` gives it back, with its poison mark, for a
    /// commit or a rollback now. `None` means a statement still runs: the end is
    /// marked and the transaction is rolled back when that statement finishes.
    ///
    /// # Errors
    /// The number is not open, or it is busy and the caller asked for a commit.
    pub fn end(&self, id: u64, commit: bool) -> Result<Option<(T, bool)>, Fault> {
        let mut state = self.lock();
        let entry = state.open.get_mut(&id).ok_or(Fault::Closed)?;
        if entry.ending.is_some() {
            return Err(Fault::Closed);
        }
        if entry.tx.is_none() {
            entry.ending = Some(commit);
            return if commit {
                Err(Fault::Broken(
                    "the transaction is busy; it is rolled back when its statement ends, nothing is saved".into(),
                ))
            } else {
                Ok(None)
            };
        }
        let Some(entry) = state.open.remove(&id) else {
            return Err(Fault::Closed);
        };
        Ok(entry.tx.map(|tx| (tx, entry.poisoned)))
    }

    /// Removes the idle transactions. The caller rolls them back, outside the lock.
    pub fn expired(&self, now: Instant) -> Vec<T> {
        let mut state = self.lock();
        let stale: Vec<u64> = state
            .open
            .iter()
            .filter(|(_, entry)| entry.tx.is_some() && now.duration_since(entry.last) > self.idle)
            .map(|(id, _)| *id)
            .collect();
        stale
            .iter()
            .filter_map(|id| state.open.remove(id))
            .filter_map(|entry| entry.tx)
            .collect()
    }

    /// Whether the number is open. A begin that is still waiting is not open.
    #[must_use]
    pub fn is_open(&self, id: u64) -> bool {
        self.lock().open.contains_key(&id)
    }

    /// How many transactions are open or being opened.
    pub fn count(&self) -> usize {
        let state = self.lock();
        state.open.len() + state.pending
    }
}
