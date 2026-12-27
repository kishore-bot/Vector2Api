//! One number for each table of an entry, and [`Writes`], the only thing that
//! moves them. Every way to write holds a `Writes` from before the first
//! statement until after the commit or the rollback; dropping it moves the
//! numbers, so a cancelled call moves them too.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::cache::remote::Seen;
use crate::cache::Cache;
use crate::driver::Fault;
use crate::failure::Failure;

/// The name that every kept answer watches: a change of anything.
const ALL: &str = "";

#[derive(Default)]
pub(crate) struct Table {
    /// Its name on the shared server too.
    pub(super) name: Arc<str>,
    /// What this worker knows of it on the shared server.
    pub(super) seen: Mutex<Seen>,
    /// Another worker writes it just now: nothing of it is kept or given.
    pub(super) busy: AtomicBool,
    /// A write of this worker that the server has not been told of.
    pub(super) owed: AtomicBool,
    moved: AtomicU64,
    /// Until this time of the cache no answer of this table is kept or given: a
    /// write with an unknown end may still arrive.
    frozen: AtomicU64,
}

impl Table {
    /// Another worker changed it: every kept answer of it goes.
    pub(super) fn moved_elsewhere(&self) {
        self.moved.fetch_add(1, Ordering::SeqCst);
    }
}

/// The numbers by name. It is only asked at the start and by maintenance; a
/// request holds the [`Table`]s of its plan already.
#[derive(Default)]
pub(crate) struct Tables(Mutex<HashMap<Box<str>, Arc<Table>>>);

impl Tables {
    fn get(&self, name: &str) -> Arc<Table> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = known.get(name) {
            return Arc::clone(found);
        }
        let made = Arc::new(Table { name: name.into(), ..Table::default() });
        Arc::clone(known.entry(name.into()).or_insert(made))
    }

    /// Every table, for a message that says to look again.
    pub(super) fn named(&self, names: &str) -> Vec<Arc<Table>> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        names.split('\n').filter_map(|name| known.get(name).cloned()).collect()
    }

    pub(super) fn every(&self) -> Vec<Arc<Table>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }
}

impl Cache {
    /// The number of a changed row of the table `word`, in lower case.
    pub(crate) fn changed(&self, word: &str) -> Arc<Table> {
        self.tables.get(word)
    }

    /// The number of a removed row of the table `word`: the database changes rows
    /// of other tables by itself then. `-` is in no table name.
    pub(crate) fn removed(&self, word: &str) -> Arc<Table> {
        self.tables.get(&format!("-{word}"))
    }

    pub(crate) fn all(&self) -> Arc<Table> {
        self.tables.get(ALL)
    }

    /// The sum of the numbers of `tables`, or None while one of them is frozen.
    /// The numbers only rise, so an equal sum means that none of them moved.
    pub(crate) fn stamp(&self, tables: &[Arc<Table>], now: Instant) -> Option<u64> {
        // The numbers first: a writer freezes a table before it moves its number,
        // so whoever sees the new number also sees the freeze.
        let sum = tables.iter().fold(0_u64, |sum, table| sum.wrapping_add(table.moved.load(Ordering::SeqCst)));
        let now = micros(self.born, now);
        let free = |table: &Arc<Table>| table.frozen.load(Ordering::SeqCst) <= now && !table.busy.load(Ordering::SeqCst);
        tables.iter().all(free).then_some(sum)
    }

    /// The guard of a write to `tables`. It costs nothing for an empty set.
    pub(crate) fn writing(self: &Arc<Self>, tables: &Set) -> Writes {
        let mut writes = self.untouched();
        writes.add(tables);
        writes
    }

    /// The guard of a transaction before its first statement.
    pub(crate) fn untouched(self: &Arc<Self>) -> Writes {
        let cache = Arc::clone(self);
        Writes { born: self.born, lasts: self.unsure, sets: Vec::new(), unsure: false, cache, mark: 0 }
    }

    /// The guard of maintenance, which may change anything.
    pub(crate) fn writing_all(self: &Arc<Self>) -> Writes {
        let all: Set = Arc::new([self.all()]);
        self.writing(&all)
    }
}

/// The tables of one plan.
pub(crate) type Set = Arc<[Arc<Table>]>;

/// The tables that one transaction or one statement may have written. Dropping
/// it only touches atomics, so it may drop under the lock of the transactions.
pub(crate) struct Writes {
    born: Instant,
    /// How long a write with an unknown end may still arrive.
    lasts: Duration,
    /// The sets of the plans that ran, each once.
    sets: Vec<Set>,
    unsure: bool,
    cache: Arc<Cache>,
    /// The name of this write on the shared server while it commits; 0 is none.
    pub(super) mark: u64,
}

impl Writes {
    pub(crate) fn add(&mut self, tables: &Set) {
        if !tables.is_empty() && !self.sets.iter().any(|known| Arc::ptr_eq(known, tables)) {
            self.sets.push(Arc::clone(tables));
        }
    }

    /// Each table of the write, once.
    pub(super) fn tables(&self) -> Vec<Arc<Table>> {
        let mut found: Vec<Arc<Table>> = Vec::new();
        for table in self.sets.iter().flat_map(|set| set.iter()) {
            if !found.iter().any(|known| Arc::ptr_eq(known, table)) {
                found.push(Arc::clone(table));
            }
        }
        found
    }

    /// Call before a commit, or before a statement that commits by itself. From
    /// here a dropped call does not know whether the database stored the write.
    pub(crate) fn committing(&mut self) {
        self.unsure = true;
    }

    /// Call with what that commit or statement said.
    pub(crate) fn ended<T>(&mut self, result: &Result<T, Fault>) {
        self.unsure = result.as_ref().err().is_some_and(not_known);
    }

    /// [`Writes::ended`] for a run that gives a [`Failure`].
    pub(crate) fn ran<T>(&mut self, result: &Result<T, Failure>) {
        self.unsure = matches!(result, Err(Failure::Fault(fault)) if not_known(fault));
    }
}

/// Whether the database may still store what it answered this to.
fn not_known(fault: &Fault) -> bool {
    matches!(fault, Fault::Unavailable(_) | Fault::TooSlow | Fault::Broken(_) | Fault::Closed)
}

impl Drop for Writes {
    fn drop(&mut self) {
        if self.sets.is_empty() {
            return;
        }
        if self.unsure {
            // The database ends a statement after its limit, so it has landed by then.
            let until = micros(self.born, Instant::now() + self.lasts);
            for table in self.sets.iter().flat_map(|set| set.iter()) {
                table.frozen.fetch_max(until, Ordering::SeqCst);
            }
        }
        // Before the numbers move: whoever sees them also sees that the server
        // does not know of this write yet, and does not ask it.
        if self.cache.remote.get().is_some() {
            self.cache.owe(&self.tables(), self.unsure.then_some(self.lasts), self.mark);
        }
        for table in self.sets.iter().flat_map(|set| set.iter()) {
            table.moved.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Microseconds from `born` to `at`: the clock of the frozen tables.
fn micros(born: Instant, at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(born).as_micros()).unwrap_or(u64::MAX)
}
