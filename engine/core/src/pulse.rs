//! Bounded request records made from typed fields and registered route labels.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};


use crate::parent::Parent;
use crate::tally::{Tally, Total};

mod record;
mod request;
mod trace;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod traces;

pub use record::{EventKind, EventRecord, Outcome, Record, Snapshot, SpanKind, SpanRecord};
pub use request::Request;
pub use trace::{Span, Trace};
use trace::State;

const MAX_RECORDS: usize = 65_536;
const MAX_SPANS: u16 = 64;
const MAX_EVENTS: usize = 32;
const MAX_ROUTE_BYTES: usize = 256;
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
/// Random for each process, so that trace and span ids of two services differ.
static ID_KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn new_id() -> [u8; 8] {
    // Never zero: the standard forbids it.
    ID_KEYS.hash_one(NEXT_ID.fetch_add(1, Relaxed)).max(1).to_be_bytes()
}

struct Ring {
    entries: VecDeque<Arc<Record>>,
    sequence: u64,
    overwritten: u64,
}

/// What one reader gets from the ring.
#[derive(Debug)]
pub struct Batch {
    pub records: Vec<Arc<Record>>,
    /// The cursor for the next read.
    pub last: u64,
    /// Records between the old cursor and this batch that the ring had to give up.
    pub lost: u64,
}

/// Process-local record sink. Producers give up on contention and never wait for a reader.
pub struct Pulse {
    ring: Mutex<Ring>,
    capacity: usize,
    sample_every: u64,
    slow_ns: u64,
    dropped: AtomicU64,
    /// Requests that have started and not ended. Jobs are not counted.
    running: AtomicUsize,
    tenant_key: RandomState,
    /// Exact numbers per route, once the routes are declared.
    tally: OnceLock<Tally>,
}

impl Pulse {
    /// Make a ring of 1 to 65,536 records. Zero samples only errors and slow requests.
    pub fn new(capacity: usize, sample_every: u64, slow: Duration) -> Option<Self> {
        (1..=MAX_RECORDS).contains(&capacity).then(|| Self {
            ring: Mutex::new(Ring {
                entries: VecDeque::with_capacity(capacity),
                sequence: 0,
                overwritten: 0,
            }),
            capacity,
            sample_every,
            slow_ns: nanos(slow),
            dropped: AtomicU64::new(0),
            running: AtomicUsize::new(0),
            tenant_key: RandomState::new(),
            tally: OnceLock::new(),
        })
    }

    /// Names the routes as `(method, path)`, in their order. The first call counts.
    pub fn declare<'a>(&self, routes: impl Iterator<Item = (&'a str, &'a str)>) {
        let _ = self.tally.set(Tally::new(routes));
    }

    /// The numbers of each route since the start, for all requests, kept or not.
    #[must_use]
    pub fn totals(&self) -> Vec<Total> {
        self.tally.get().map_or_else(Vec::new, Tally::totals)
    }

    /// One of this many requests is kept; 0 keeps only errors and slow ones.
    #[must_use]
    pub fn sample_every(&self) -> u64 {
        self.sample_every
    }

    /// Requests that take this long or longer are slow.
    #[must_use]
    pub fn slow_ns(&self) -> u64 {
        self.slow_ns
    }

    /// Requests that run now.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.running.load(Relaxed)
    }

    /// Records that found the ring busy and were given up.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// At most `limit` records after the cursor. The lock is held only to clone
    /// that many pointers, so writers rarely find the ring busy.
    #[must_use]
    pub fn read(&self, after: u64, limit: usize) -> Batch {
        let ring = self.ring.lock().expect("Pulse ring lock");
        // A cursor from before a restart starts again.
        let after = if after > ring.sequence { 0 } else { after };
        let first = ring.entries.front().map_or(ring.sequence + 1, |record| record.sequence);
        let skip = usize::try_from((after + 1).saturating_sub(first)).unwrap_or(usize::MAX);
        let records: Vec<_> = ring.entries.iter().skip(skip).take(limit).cloned().collect();
        Batch {
            last: records.last().map_or(after, |record| record.sequence),
            lost: first.saturating_sub(after + 1),
            records,
        }
    }

    /// Begin a request. Dropping its guard early records cancellation.
    pub fn start(self: &Arc<Self>) -> Request {
        self.running.fetch_add(1, Relaxed);
        let id = NEXT_REQUEST.fetch_add(1, Relaxed);
        Request {
            counted: true,
            pulse: self.clone(),
            trace: Arc::new(Trace {
                id,
                start: Instant::now(),
                next_span: AtomicU16::new(1),
                method: AtomicUsize::new(usize::MAX),
                slot: AtomicUsize::new(0),
                sampled: AtomicBool::new(self.sample_every > 0 && id.is_multiple_of(self.sample_every)),
                state: Mutex::new(State::default()),
            }),
            status: None,
            memory_bytes: None,
            in_flight: None,
            finished: false,
        }
    }

    /// Begin a background job record with a declared job name.
    pub fn start_job(self: &Arc<Self>, name: &str) -> Request {
        let mut request = self.start();
        request.counted = false;
        self.running.fetch_sub(1, Relaxed);
        if name.len() <= MAX_ROUTE_BYTES - "job/".len() {
            request.trace.route(&Arc::from(format!("job/{name}")));
        }
        request
    }

    /// Begin the record of a call that another service of the app made. `from`
    /// is what its signed statement says, never a header of a client.
    pub fn start_served(self: &Arc<Self>, name: &str, from: Option<Parent>) -> Request {
        let request = self.start_job(name);
        if let Some(from) = from {
            request.trace.parent(from);
            if from.flags & 1 == 1 {
                request.trace.sampled.store(true, Relaxed);
            }
        }
        request
    }

    /// Copy all retained records. More than one reader can take snapshots.
    pub fn snapshot(&self) -> Snapshot {
        self.records_after(0)
    }

    /// Copy retained records with an insertion sequence greater than the cursor.
    pub fn records_after(&self, after: u64) -> Snapshot {
        let (entries, overwritten) = {
            let ring = self.ring.lock().expect("Pulse ring lock");
            let entries = ring
                .entries
                .iter()
                .filter(|record| record.sequence > after)
                .cloned()
                .collect::<Vec<_>>();
            (entries, ring.overwritten)
        };
        Snapshot {
            records: entries.iter().map(|record| (**record).clone()).collect(),
            dropped: self.dropped.load(Relaxed),
            overwritten,
        }
    }

    fn insert(&self, mut record: Record) {
        let Ok(mut ring) = self.ring.try_lock() else {
            self.dropped.fetch_add(1, Relaxed);
            return;
        };
        if ring.entries.len() == self.capacity {
            ring.entries.pop_front();
            ring.overwritten += 1;
        }
        ring.sequence += 1;
        record.sequence = ring.sequence;
        ring.entries.push_back(Arc::new(record));
    }
}

fn nanos(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap_or(u64::MAX)
}
