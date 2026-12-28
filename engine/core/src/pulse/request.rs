//! The guard of one request: its end makes the record.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use crate::tally::METHODS;
use super::{Trace, Record, EventRecord, EventKind, Outcome, Pulse, nanos, MAX_SPANS, MAX_EVENTS};

/// Owns request completion and records cancellation if dropped before finishing.
pub struct Request {
    pub(super) pulse: Arc<Pulse>,
    pub(super) trace: Arc<Trace>,
    pub(super) status: Option<u16>,
    pub(super) memory_bytes: Option<u64>,
    pub(super) in_flight: Option<usize>,
    pub(super) finished: bool,
    /// It is one of [`Pulse::in_flight`].
    pub(super) counted: bool,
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
