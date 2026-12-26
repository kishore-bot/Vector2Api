//! The open flows of one set: what a number of the engine stands for. Each flow
//! has its own lock, so flows do not wait for each other; the list of free
//! places is locked only to open and to close. Nothing is called and no entry is
//! dropped while a lock is held: entries are given back to the caller.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most open flows in one process.
pub(crate) const PROCESS_LIMIT: usize = 1024;
/// The most open flows that one module gives at once.
pub(crate) const MODULE_LIMIT: usize = 256;
/// A flow that nobody asks for this long is closed.
pub(crate) const IDLE: Duration = Duration::from_secs(300);

static OPEN: AtomicUsize = AtomicUsize::new(0);

/// The place of one flow, in the process and in its module. Dropping it gives
/// both back.
pub(crate) struct Place {
    module: Arc<AtomicUsize>,
}

impl Place {
    /// `None` when the module or the process is full.
    pub(crate) fn take(module: &Arc<AtomicUsize>) -> Option<Self> {
        let add = |limit: usize| move |open: usize| (open < limit).then_some(open + 1);
        module.try_update(Relaxed, Relaxed, add(MODULE_LIMIT)).ok()?;
        if OPEN.try_update(Relaxed, Relaxed, add(PROCESS_LIMIT)).is_err() {
            module.fetch_sub(1, Relaxed);
            return None;
        }
        Some(Self { module: Arc::clone(module) })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.module.fetch_sub(1, Relaxed);
        OPEN.fetch_sub(1, Relaxed);
    }
}

/// Who reads a flow. Only the owner reads and closes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum By {
    /// A `FlowReader` of the engine.
    Engine,
    /// The module at this place of the providers.
    Module(u32),
}

pub(crate) struct Entry {
    /// The service number of the flow service, or of the call whose answer held
    /// the flow: it names the module that gives it.
    pub source: u32,
    /// The place of that module in the providers.
    pub provider: u32,
    /// The number of the module. It never goes to another module or to Python.
    pub number: i64,
    pub by: By,
    pub tenant: Option<Arc<str>>,
    /// An ask waits at the module: one at a time.
    pub asking: bool,
    /// A live client is attached, so silence is not a reason to close.
    pub live: bool,
    /// When somebody last asked or got an answer.
    pub used: Instant,
    /// Gives the place in the limits back when the flow goes.
    pub _place: Place,
}

#[derive(Default)]
struct Slot {
    generation: u32,
    entry: Option<Entry>,
}

/// Why an ask was refused. A flow of another owner is `Unknown` too, so nobody
/// learns that it exists.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Denied {
    Unknown,
    Busy,
}

pub(crate) struct Table {
    slots: Box<[Mutex<Slot>]>,
    free: Mutex<Vec<u32>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Table {
    pub(crate) fn new() -> Self {
        Self {
            slots: (0..PROCESS_LIMIT).map(|_| Mutex::default()).collect(),
            free: Mutex::new((0..PROCESS_LIMIT as u32).rev().collect()),
        }
    }

    /// Gives the number of the new flow: its slot and the generation of the slot,
    /// so an old number never fits a new flow.
    pub(crate) fn insert(&self, entry: Entry) -> Result<u64, Entry> {
        let Some(index) = lock(&self.free).pop() else {
            return Err(entry);
        };
        let mut slot = lock(&self.slots[index as usize]);
        slot.entry = Some(entry);
        Ok((u64::from(slot.generation) << 32) | u64::from(index))
    }

    fn slot(&self, number: u64) -> Option<MutexGuard<'_, Slot>> {
        let slot = lock(self.slots.get(number as u32 as usize)?);
        (slot.generation == (number >> 32) as u32 && slot.entry.is_some()).then_some(slot)
    }

    fn free(&self, mut slot: MutexGuard<'_, Slot>, index: u32) -> Option<Entry> {
        let entry = slot.entry.take();
        slot.generation = slot.generation.wrapping_add(1);
        drop(slot);
        lock(&self.free).push(index);
        entry
    }

    /// Marks that an ask starts. Gives the source and the number of the module.
    pub(crate) fn begin(&self, number: u64, by: By, now: Instant) -> Result<(u32, i64), Denied> {
        let mut slot = self.slot(number).ok_or(Denied::Unknown)?;
        let entry = slot.entry.as_mut().ok_or(Denied::Unknown)?;
        if entry.by != by {
            return Err(Denied::Unknown);
        }
        if entry.asking {
            return Err(Denied::Busy);
        }
        entry.asking = true;
        entry.used = now;
        Ok((entry.source, entry.number))
    }

    /// Marks that the ask has its answer. A flow that is over leaves the table.
    pub(crate) fn end(&self, number: u64, over: bool, now: Instant) -> Option<Entry> {
        let mut slot = self.slot(number)?;
        if over {
            return self.free(slot, number as u32);
        }
        if let Some(entry) = slot.entry.as_mut() {
            entry.asking = false;
            entry.used = now;
        }
        None
    }

    /// Removes the flow of this owner: it is closed.
    pub(crate) fn take(&self, number: u64, by: By) -> Option<Entry> {
        let slot = self.slot(number)?;
        if slot.entry.as_ref().is_none_or(|entry| entry.by != by) {
            return None;
        }
        self.free(slot, number as u32)
    }

    /// Hands the flow of `from` to another owner. Refused while an ask waits: its
    /// block would go to the old owner.
    pub(crate) fn give(&self, number: u64, from: By, to: By, tenant: Option<&Arc<str>>, now: Instant) -> bool {
        let Some(mut slot) = self.slot(number) else {
            return false;
        };
        let Some(entry) = slot.entry.as_mut().filter(|entry| entry.by == from && !entry.asking) else {
            return false;
        };
        entry.by = to;
        entry.used = now;
        if let Some(tenant) = tenant {
            entry.tenant = Some(Arc::clone(tenant));
        }
        true
    }

    pub(crate) fn set_live(&self, number: u64, live: bool, now: Instant) {
        if let Some(mut slot) = self.slot(number)
            && let Some(entry) = slot.entry.as_mut()
        {
            entry.live = live;
            entry.used = now;
        }
    }

    /// Removes every flow that `leaves` says yes to.
    pub(crate) fn take_where(&self, leaves: impl Fn(&Entry) -> bool) -> Vec<Entry> {
        let mut taken = Vec::new();
        for (index, slot) in self.slots.iter().enumerate() {
            let slot = lock(slot);
            if slot.entry.as_ref().is_some_and(&leaves) {
                taken.extend(self.free(slot, index as u32));
            }
        }
        taken
    }

    /// Removes the flows that nobody asked for in [`IDLE`]. A flow with an ask
    /// that waits, or with a live client, is not idle.
    pub(crate) fn sweep(&self, now: Instant) -> Vec<Entry> {
        self.take_where(|entry| !entry.asking && !entry.live && now.saturating_duration_since(entry.used) >= IDLE)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::time::Instant;

    use super::{By, Denied, Entry, IDLE, MODULE_LIMIT, Place, Table};

    fn entry(by: By, module: &Arc<AtomicUsize>) -> Entry {
        Entry {
            source: 0,
            provider: 0,
            number: 7,
            by,
            tenant: None,
            asking: false,
            live: false,
            used: Instant::now(),
            _place: Place::take(module).expect("room"),
        }
    }

    #[test]
    fn only_the_owner_asks_and_closes_and_one_ask_at_a_time() {
        let (table, module) = (Table::new(), Arc::default());
        let number = table.insert(entry(By::Module(1), &module)).ok().expect("room");
        let now = Instant::now();
        assert_eq!(table.begin(number, By::Module(2), now), Err(Denied::Unknown));
        assert_eq!(table.begin(number, By::Engine, now), Err(Denied::Unknown));
        assert!(table.take(number, By::Module(2)).is_none());
        assert_eq!(table.begin(number, By::Module(1), now), Ok((0, 7)));
        assert_eq!(table.begin(number, By::Module(1), now), Err(Denied::Busy));
        assert!(table.end(number, false, now).is_none());
        assert!(table.begin(number, By::Module(1), now).is_ok());
        assert!(table.end(number, true, now).is_some());
        assert_eq!(table.begin(number, By::Module(1), now), Err(Denied::Unknown));
    }

    #[test]
    fn an_old_number_never_fits_a_new_flow() {
        let (table, module) = (Table::new(), Arc::default());
        let first = table.insert(entry(By::Engine, &module)).ok().expect("room");
        drop(table.take(first, By::Engine));
        let second = table.insert(entry(By::Engine, &module)).ok().expect("room");
        assert_ne!(first, second);
        assert!(table.take(first, By::Engine).is_none());
        assert!(table.take(second, By::Engine).is_some());
    }

    #[test]
    fn giving_on_changes_the_owner_and_waits_for_the_ask() {
        let (table, module) = (Table::new(), Arc::default());
        let number = table.insert(entry(By::Module(1), &module)).ok().expect("room");
        let now = Instant::now();
        assert!(!table.give(number, By::Module(2), By::Engine, None, now));
        table.begin(number, By::Module(1), now).expect("free");
        assert!(!table.give(number, By::Module(1), By::Engine, None, now));
        drop(table.end(number, false, now));
        assert!(table.give(number, By::Module(1), By::Engine, None, now));
        assert!(table.take(number, By::Module(1)).is_none());
        assert!(table.take(number, By::Engine).is_some());
    }

    #[test]
    fn idle_flows_are_swept_but_not_the_asked_or_live_ones() {
        let (table, module) = (Table::new(), Arc::default());
        let idle = table.insert(entry(By::Engine, &module)).ok().expect("room");
        let asked = table.insert(entry(By::Engine, &module)).ok().expect("room");
        let live = table.insert(entry(By::Engine, &module)).ok().expect("room");
        let start = Instant::now();
        table.begin(asked, By::Engine, start).expect("free");
        table.set_live(live, true, start);
        assert!(table.sweep(start).is_empty());
        assert_eq!(table.sweep(start + IDLE).len(), 1);
        assert!(table.take(idle, By::Engine).is_none());
        assert!(table.take(asked, By::Engine).is_some());
        assert!(table.take(live, By::Engine).is_some());
    }

    #[test]
    fn a_module_has_its_limit_and_a_closed_flow_gives_its_place_back() {
        let module = Arc::new(AtomicUsize::new(0));
        let places: Vec<Place> = (0..MODULE_LIMIT).filter_map(|_| Place::take(&module)).collect();
        // Other tests use places of the process too, so only the module is counted.
        assert_eq!(places.len(), MODULE_LIMIT);
        assert!(Place::take(&module).is_none());
        drop(places);
        assert_eq!(module.load(Relaxed), 0);
        assert!(Place::take(&module).is_some());
    }
}
