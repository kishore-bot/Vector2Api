//! The place, the seats and the record of one request. Given back on drop.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use http::StatusCode;
use v2_core::limits::Permit;
use v2_core::pulse::{Outcome, Request as PulseRequest, Span};
use v2_security::AdaptivePermit;

use crate::session::{Claim, Seat};

#[derive(Default)]
pub(super) struct Counters {
    pub(super) in_flight: AtomicUsize,
    pub(super) served: AtomicU64,
    pub(super) shed: AtomicU64,
    pub(super) cancelled: AtomicU64,
    pub(super) memory_bytes: AtomicU64,
}

pub(super) struct Finish {
    pub(super) counters: Arc<Counters>,
    pub(super) entered: bool,
    pub(super) sent: bool,
    pub(super) shed: bool,
    pub(super) status: Option<StatusCode>,
    pub(super) result: Option<Outcome>,
    pub(super) record: Option<PulseRequest>,
    pub(super) endpoint: Option<Span>,
    pub(super) writing: Option<Span>,
    pub(super) permits: [Option<Permit>; 3],
    pub(super) adaptive_permit: Option<AdaptivePermit>,
    pub(super) session: Option<Seat>,
    /// The live seat that a body in parts will need.
    pub(super) live_body: Option<Claim>,
    pub(super) authenticated: Option<Seat>,
    /// The wrapper of the errors of the admitted call.
    pub(super) refusal: u16,
}

impl Finish {
    pub(super) fn new(counters: Arc<Counters>, record: Option<PulseRequest>) -> Self {
        Self {
            refusal: 0,
            counters,
            entered: false,
            sent: false,
            shed: false,
            status: None,
            result: None,
            record,
            endpoint: None,
            writing: None,
            permits: [None, None, None],
            adaptive_permit: None,
            session: None,
            live_body: None,
            authenticated: None,
        }
    }

    pub(super) fn enter(&mut self, max: usize) -> bool {
        let admission = self
            .counters
            .in_flight
            .try_update(Relaxed, Relaxed, |n| (n < max).then(|| n + 1));
        let in_flight = match admission {
            Ok(previous) => {
                self.entered = true;
                previous + 1
            }
            Err(current) => current,
        };
        if let Some(record) = self.record.as_mut() {
            let memory = self.counters.memory_bytes.load(Relaxed);
            record.resources((memory != 0).then_some(memory), in_flight);
        }
        self.entered
    }

    /// Gives the place back before the end.
    pub(super) fn leave(&mut self) {
        if std::mem::take(&mut self.entered) {
            self.counters.in_flight.fetch_sub(1, Relaxed);
        }
    }

    pub(super) fn refused(&mut self, status: StatusCode) {
        self.shed = matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        );
    }

    pub(super) fn handled(&mut self) {
        self.sent = true;
        self.result.get_or_insert(match self.status {
            Some(status) if status.is_client_error() || status.is_server_error() => Outcome::Error,
            _ => Outcome::Completed,
        });
    }
}

impl Drop for Finish {
    fn drop(&mut self) {
        let entered = self.entered;
        self.leave();
        let counter = if self.shed {
            Some(&self.counters.shed)
        } else if self.sent && !matches!(self.result, Some(Outcome::Cancelled)) {
            Some(&self.counters.served)
        } else {
            entered.then_some(&self.counters.cancelled)
        };
        if let Some(counter) = counter {
            counter.fetch_add(1, Relaxed);
        }
        self.writing.take();
        self.endpoint.take();
        if let Some(record) = self.record.take() {
            let outcome = if self.shed {
                Outcome::Overload
            } else {
                self.result.unwrap_or(Outcome::Cancelled)
            };
            record.finish(self.status.map(|status| status.as_u16()), outcome);
        }
    }
}
