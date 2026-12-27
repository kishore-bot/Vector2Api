//! Bounded request records made from typed fields and registered route labels.

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use http::Method;

use crate::parent::Parent;
use crate::tally::{METHODS, Tally, Total};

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

macro_rules! labels {
    ($(#[$doc:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }

        impl $name {
            /// Stable label for exporting the record.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

labels! {
    /// One timed operation.
    SpanKind {
        Admission => "admission",
        Security => "security",
        Validation => "validation",
        Body => "body",
        Endpoint => "endpoint",
        Native => "native",
        Database => "database",
        Cache => "cache",
        Outside => "outside",
        File => "file",
        LockWait => "lock_wait",
        Serialization => "serialization",
        Response => "response",
        Manual => "manual",
        Job => "job",
        Event => "event",
    }
}

labels! {
    /// A notable condition with no user data attached.
    EventKind {
        SlowQuery => "slow_query",
        Overload => "overload",
        Cancel => "cancel",
        Retry => "retry",
        Deadline => "deadline",
        Mark => "mark",
        Slow => "slow",
    }
}

labels! {
    /// Result of the request from the server's perspective.
    Outcome {
        Completed => "completed",
        Error => "error",
        Overload => "overload",
        Deadline => "deadline",
        Cancelled => "cancelled",
    }
}

/// A span measured relative to the beginning of the request.
#[derive(Clone, Debug)]
pub struct SpanRecord {
    pub id: u16,
    pub parent: Option<u16>,
    pub kind: SpanKind,
    pub start_ns: u64,
    pub duration_ns: u64,
}

/// An event measured relative to the beginning of the request.
#[derive(Clone, Debug)]
pub struct EventRecord {
    pub parent: Option<u16>,
    pub kind: EventKind,
    pub at_ns: u64,
}

/// Privacy-filtered request summary. Memory is the latest process RSS sample.
#[derive(Clone, Debug)]
pub struct Record {
    pub id: u64,
    pub sequence: u64,
    pub route: Option<Arc<str>>,
    /// The method of the request. `None` for a job.
    pub method: Option<&'static str>,
    /// When the request ended, in nanoseconds since 1970.
    pub ended_unix_ns: u64,
    /// The position of a trusted caller in its trace.
    pub parent: Option<Parent>,
    /// The ids that this request gave to the services it called. Its trace id is
    /// that of `parent` when there is one.
    pub own: Option<Parent>,
    pub status: Option<u16>,
    pub outcome: Outcome,
    pub duration_ns: u64,
    pub tenant: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub in_flight: Option<usize>,
    pub spans: Vec<SpanRecord>,
    pub events: Vec<EventRecord>,
}

/// A copy of the retained records in insertion order, with cumulative loss counts.
#[derive(Debug)]
pub struct Snapshot {
    pub records: Vec<Record>,
    pub dropped: u64,
    pub overwritten: u64,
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

#[derive(Debug, Default)]
struct State {
    route: Option<Arc<str>>,
    tenant: Option<u64>,
    parent: Option<Parent>,
    own: Option<Parent>,
    spans: Vec<SpanRecord>,
    events: Vec<EventRecord>,
    closed: bool,
}

/// Shared trace context for an active request.
pub struct Trace {
    id: u64,
    start: Instant,
    next_span: AtomicU16,
    /// The place in [`METHODS`]; past its end for a job.
    method: AtomicUsize,
    /// The route: 0 without one, else its number plus one.
    slot: AtomicUsize,
    /// Kept by the sampling: here, or by the service that called.
    sampled: AtomicBool,
    state: Mutex<State>,
}

impl std::fmt::Debug for Trace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trace").field("id", &self.id).finish()
    }
}

impl Trace {
    /// Begin a bounded span. The span can travel across threads and records on drop.
    pub fn span(self: &Arc<Self>, kind: SpanKind, parent: Option<u16>) -> Span {
        let id = self
            .next_span
            .try_update(Relaxed, Relaxed, |id| (id <= MAX_SPANS).then_some(id + 1))
            .ok();
        Span {
            id,
            trace: id.map(|_| self.clone()),
            start_ns: id.map_or(0, |_| nanos(self.start.elapsed())),
            kind,
            parent,
        }
    }

    /// Record a typed event if space is available.
    pub fn event(&self, kind: EventKind, parent: Option<u16>) {
        if let Ok(mut state) = self.state.try_lock()
            && !state.closed
            && state.events.len() < MAX_EVENTS
        {
            state.events.push(EventRecord {
                parent,
                kind,
                at_ns: nanos(self.start.elapsed()),
            });
        }
    }

    pub fn route(&self, label: &Arc<str>) {
        if label.len() <= MAX_ROUTE_BYTES
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/{}._-:*".contains(&b))
            && let Ok(mut state) = self.state.try_lock()
        {
            state.route = Some(label.clone());
        }
    }

    /// Keeps the method, as one of the known names.
    pub fn method(&self, method: &Method) {
        let at = METHODS.iter().position(|known| *known == method.as_str()).unwrap_or(0);
        self.method.store(at, Relaxed);
    }

    /// Keeps the route by its number in the declared routes.
    pub fn matched(&self, route: usize) {
        self.slot.store(route + 1, Relaxed);
    }

    /// Keeps the position of a caller that the app trusts.
    pub fn parent(&self, parent: Parent) {
        if let Ok(mut state) = self.state.try_lock() {
            state.parent = Some(parent);
        }
    }

    /// What a call to another service carries: the trace of the trusted caller,
    /// or a new one, and the id of this request's own span. The flag says that
    /// this request is kept by the sampling.
    pub fn context(&self) -> Option<Parent> {
        let mut state = self.state.lock().ok()?;
        if state.closed {
            return None;
        }
        let parent = state.parent;
        let flags = u8::from(self.sampled.load(Relaxed));
        Some(*state.own.get_or_insert_with(|| Parent {
            trace_id: parent.map_or_else(
                || {
                    let mut id = [0; 16];
                    id[..8].copy_from_slice(&new_id());
                    id[8..].copy_from_slice(&new_id());
                    id
                },
                |parent| parent.trace_id,
            ),
            span_id: new_id(),
            flags,
        }))
    }

    pub fn tenant(&self, pulse: &Pulse, tenant: &impl Hash) {
        if let Ok(mut state) = self.state.try_lock() {
            state.tenant = Some(pulse.tenant_key.hash_one(tenant));
        }
    }
}

/// An active span. Its parent ID is an optional link within the same request.
pub struct Span {
    id: Option<u16>,
    trace: Option<Arc<Trace>>,
    kind: SpanKind,
    parent: Option<u16>,
    start_ns: u64,
}

impl Span {
    /// Get the allocated span ID for use as a parent.
    pub fn id(&self) -> Option<u16> {
        self.id
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let (Some(id), Some(trace)) = (self.id, &self.trace)
            && let Ok(mut state) = trace.state.try_lock()
            && !state.closed
        {
            state.spans.push(SpanRecord {
                id,
                parent: self.parent,
                kind: self.kind,
                start_ns: self.start_ns,
                duration_ns: nanos(trace.start.elapsed()).saturating_sub(self.start_ns),
            });
        }
    }
}

/// Owns request completion and records cancellation if dropped before finishing.
pub struct Request {
    pulse: Arc<Pulse>,
    trace: Arc<Trace>,
    status: Option<u16>,
    memory_bytes: Option<u64>,
    in_flight: Option<usize>,
    finished: bool,
    /// It is one of [`Pulse::in_flight`].
    counted: bool,
}

impl Request {
    /// Get the context for adding spans and typed events.
    pub fn trace(&self) -> &Arc<Trace> {
        &self.trace
    }

    /// Capture process memory and admission pressure, if available.
    pub fn resources(&mut self, memory_bytes: Option<u64>, in_flight: usize) {
        self.memory_bytes = memory_bytes;
        self.in_flight = Some(in_flight);
    }

    /// Store the response status, including for cancellation during a response.
    pub fn response_status(&mut self, status: u16) {
        self.status = Some(status);
    }

    /// Publish the completed request according to the sampling policy.
    pub fn finish(mut self, status: Option<u16>, outcome: Outcome) {
        self.status = status;
        self.publish(outcome);
        self.finished = true;
    }

    fn publish(&self, outcome: Outcome) {
        let duration = self.trace.start.elapsed();
        let duration_ns = nanos(duration);
        let slow = duration_ns >= self.pulse.slow_ns;
        let slot = self.trace.slot.load(Relaxed);
        let tally = self.pulse.tally.get();
        if let Some(tally) = tally {
            tally.add(self.trace.method.load(Relaxed), slot, self.status, outcome, duration, slow);
        }
        let keep = slow
            || outcome != Outcome::Completed
            || self.status.is_some_and(|status| status >= 400)
            || self.trace.sampled.load(Relaxed);
        let Ok(mut state) = self.trace.state.try_lock() else {
            if keep {
                self.pulse.dropped.fetch_add(1, Relaxed);
            }
            return;
        };
        state.closed = true;
        if !keep {
            return;
        }
        let mut spans = std::mem::take(&mut state.spans);
        let mut events = std::mem::take(&mut state.events);
        let route = state.route.take().or_else(|| tally.and_then(|tally| tally.route(slot)).map(Arc::from));
        let parent = state.parent.take();
        let own = state.own.take();
        let tenant = state.tenant.take();
        drop(state);
        // Reserve space for the final conditions, even if the handler filled its event budget.
        let final_event = match outcome {
            Outcome::Overload => Some(EventKind::Overload),
            Outcome::Deadline => Some(EventKind::Deadline),
            Outcome::Cancelled => Some(EventKind::Cancel),
            _ => None,
        };
        events.truncate(MAX_EVENTS - usize::from(final_event.is_some()) - usize::from(slow));
        for kind in [final_event, slow.then_some(EventKind::Slow)]
            .into_iter()
            .flatten()
        {
            events.push(EventRecord {
                parent: None,
                kind,
                at_ns: duration_ns,
            });
        }
        spans.sort_unstable_by_key(|span| span.id);
        let available = spans
            .iter()
            .fold(0_u64, |bits, span| bits | (1 << (span.id - 1)));
        let present = |id: &u16| (1..=MAX_SPANS).contains(id) && available & (1 << (id - 1)) != 0;
        for span in &mut spans {
            span.parent = span
                .parent
                .filter(|parent| *parent < span.id && present(parent));
        }
        for event in &mut events {
            event.parent = event.parent.filter(present);
        }
        self.pulse.insert(Record {
            id: self.trace.id,
            sequence: 0,
            route,
            method: METHODS.get(self.trace.method.load(Relaxed)).copied(),
            ended_unix_ns: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, nanos),
            parent,
            own,
            status: self.status,
            outcome,
            duration_ns,
            tenant,
            memory_bytes: self.memory_bytes,
            in_flight: self.in_flight,
            spans,
            events,
        });
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Outcome::Cancelled);
        }
        if self.counted {
            self.pulse.running.fetch_sub(1, Relaxed);
        }
    }
}

fn nanos(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_gets_a_batch_and_learns_what_it_lost() {
        let pulse = Arc::new(Pulse::new(3, 1, Duration::MAX).unwrap());
        for _ in 0..5 {
            pulse.start().finish(Some(200), Outcome::Completed);
        }
        let batch = pulse.read(0, 2);
        assert_eq!((batch.records.len(), batch.last, batch.lost), (2, 4, 2));
        let rest = pulse.read(batch.last, 10);
        assert_eq!((rest.records.len(), rest.last, rest.lost), (1, 5, 0));
        assert_eq!(pulse.read(99, 10).records.len(), 3);
    }

    #[test]
    fn many_writers_lose_no_count_and_the_ring_stays_bounded() {
        let pulse = Arc::new(Pulse::new(8, 1, Duration::MAX).unwrap());
        pulse.declare([("GET", "/a")].into_iter());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..500 {
                        let request = pulse.start();
                        request.trace().matched(0);
                        request.finish(Some(200), Outcome::Completed);
                    }
                });
            }
        });
        assert_eq!(pulse.totals()[0].classes[0], 4000);
        let batch = pulse.read(0, 100);
        assert!(batch.records.len() <= 8);
        assert_eq!(batch.last + pulse.dropped(), 4000);
    }

    #[test]
    fn in_flight_counts_requests_until_they_end_and_no_job() {
        let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).unwrap());
        let (one, two) = (pulse.start(), pulse.start());
        let job = pulse.start_job("mail");
        assert_eq!(pulse.in_flight(), 2);
        one.finish(Some(200), Outcome::Completed);
        drop(two);
        drop(job);
        assert_eq!(pulse.in_flight(), 0);
    }

    #[test]
    fn a_record_names_the_declared_route_and_no_value_of_the_request() {
        let pulse = Arc::new(Pulse::new(1, 1, Duration::MAX).unwrap());
        pulse.declare([("GET", "/users/{id}")].into_iter());
        let request = pulse.start();
        request.trace().method(&Method::from_bytes(b"SECRET-VALUE").unwrap());
        request.trace().matched(0);
        request.trace().tenant(&pulse, &"private-tenant");
        request.finish(Some(200), Outcome::Completed);
        let record = &pulse.snapshot().records[0];
        assert_eq!(record.route.as_deref(), Some("/users/{id}"));
        assert_eq!(record.method, Some("_OTHER"));
        let text = format!("{record:?}");
        assert!(!text.contains("private-tenant") && !text.contains("SECRET-VALUE"));
    }

    #[test]
    fn pulse_retains_errors_and_slow_results_and_exports_in_completion_order() {
        assert!(Pulse::new(0, 0, Duration::MAX).is_none());
        assert!(Pulse::new(MAX_RECORDS + 1, 0, Duration::MAX).is_none());
        let pulse = Arc::new(Pulse::new(2, 0, Duration::MAX).unwrap());
        pulse.start().finish(Some(200), Outcome::Completed);
        assert!(pulse.snapshot().records.is_empty());
        let first = pulse.start();
        pulse.start().finish(Some(400), Outcome::Error);
        first.finish(Some(500), Outcome::Error);
        let snapshot = pulse.snapshot();
        assert_eq!(snapshot.records.len(), 2);
        let newer = &snapshot.records[0];
        let older = &snapshot.records[1];
        assert!(older.id < newer.id);
        assert!(newer.sequence < older.sequence);
        assert_eq!(pulse.records_after(newer.sequence).records[0].id, older.id);
        drop(pulse.start());
        let snapshot = pulse.snapshot();
        assert_eq!(snapshot.overwritten, 1);
        assert_eq!(snapshot.records[1].outcome.as_str(), "cancelled");
        assert_eq!(snapshot.records[1].events[0].kind.as_str(), "cancel");
        let slow = Arc::new(Pulse::new(1, 0, Duration::ZERO).unwrap());
        slow.start().finish(Some(204), Outcome::Completed);
        assert_eq!(slow.snapshot().records[0].events[0].kind, EventKind::Slow);
    }

    #[test]
    fn pulse_bounds_spans_events_and_writes_under_contention() {
        let pulse = Arc::new(Pulse::new(1, 1, Duration::ZERO).unwrap());
        let request = pulse.start();
        let trace = request.trace();
        let parent = trace.span(SpanKind::Endpoint, None);
        for _ in 0..MAX_SPANS {
            drop(trace.span(SpanKind::Database, parent.id()));
        }
        for _ in 0..=MAX_EVENTS {
            trace.event(EventKind::Mark, parent.id());
        }
        drop(parent);
        request.finish(Some(504), Outcome::Deadline);
        let snapshot = pulse.snapshot();
        let record = &snapshot.records[0];
        assert_eq!(record.spans.len(), usize::from(MAX_SPANS));
        assert_eq!(record.spans[1].kind.as_str(), "database");
        assert_eq!(record.spans[1].parent, Some(record.spans[0].id));
        assert_eq!(record.events.len(), MAX_EVENTS);
        assert_eq!(record.events[MAX_EVENTS - 2].kind, EventKind::Deadline);
        assert_eq!(record.events[MAX_EVENTS - 1].kind, EventKind::Slow);
        let lock = pulse.ring.lock().unwrap();
        pulse.start().finish(Some(200), Outcome::Completed);
        drop(lock);
        assert_eq!(pulse.snapshot().dropped, 1);
    }
}

#[cfg(test)]
mod traces {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{Outcome, Pulse};
    use crate::parent::Parent;

    const FROM: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn a_served_call_goes_on_with_the_trace_and_is_kept_when_the_caller_keeps_it() {
        let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).expect("size"));
        let from = Parent::parse(FROM.as_bytes()).expect("valid");
        let request = pulse.start_served("P.price", Some(from));
        let onward = request.trace().context().expect("context");
        assert_eq!(onward.trace_id, from.trace_id);
        assert_ne!(onward.span_id, from.span_id);
        assert_eq!(Parent::parse(onward.to_text().as_bytes()), Some(onward));
        request.finish(Some(200), Outcome::Completed);
        let record = pulse.snapshot().records.remove(0);
        assert_eq!((record.parent, record.own), (Some(from), Some(onward)));
    }

    #[test]
    fn without_a_caller_the_trace_is_new_and_the_sampling_is_ours() {
        let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).expect("size"));
        let request = pulse.start();
        let one = request.trace().context().expect("context");
        assert_eq!((one.flags, request.trace().context()), (0, Some(one)));
        let other = pulse.start();
        assert_ne!(one.trace_id, other.trace().context().expect("context").trace_id);
        // Ended, not dropped: a call that was cut off is always kept.
        other.finish(Some(200), Outcome::Completed);
        // A header of a client never turns the sampling on.
        request.trace().parent(Parent::parse(FROM.as_bytes()).expect("valid"));
        request.finish(Some(200), Outcome::Completed);
        assert!(pulse.snapshot().records.is_empty());
    }
}
