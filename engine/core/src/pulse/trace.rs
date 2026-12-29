//! The trace of a request that runs, and its spans.

use std::hash::{BuildHasher, Hash};
use super::new_id;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use http::Method;
use crate::parent::Parent;
use crate::tally::METHODS;
use super::{SpanRecord, EventRecord, SpanKind, EventKind, Pulse, nanos, MAX_SPANS, MAX_EVENTS, MAX_ROUTE_BYTES};

#[derive(Debug, Default)]
pub(super) struct State {
    pub(super) route: Option<Arc<str>>,
    pub(super) tenant: Option<u64>,
    pub(super) parent: Option<Parent>,
    pub(super) own: Option<Parent>,
    pub(super) spans: Vec<SpanRecord>,
    pub(super) events: Vec<EventRecord>,
    pub(super) closed: bool,
}

/// Shared trace context for an active request.
pub struct Trace {
    pub(super) id: u64,
    pub(super) start: Instant,
    pub(super) next_span: AtomicU16,
    /// The place in [`METHODS`]; past its end for a job.
    pub(super) method: AtomicUsize,
    /// The route: 0 without one, else its number plus one.
    pub(super) slot: AtomicUsize,
    /// Kept by the sampling: here, or by the service that called.
    pub(super) sampled: AtomicBool,
    pub(super) state: Mutex<State>,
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
