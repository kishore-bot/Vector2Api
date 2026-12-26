//! The counters and limits that all requests of one HTTP/3 server share.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use tokio::time::sleep;
use v2_core::pulse::Pulse;
use v2_runtime::Service;

use crate::session::Sessions;
use crate::{Limits, Stats};

pub(super) struct Shared {
    pub(super) service: Arc<dyn Service>,
    pub(super) pulse: Option<Arc<Pulse>>,
    pub(super) limits: Limits,
    pub(super) event_sessions: OnceLock<Arc<Sessions>>,
    pub(super) in_flight: AtomicUsize,
    pub(super) served: AtomicU64,
    pub(super) shed: AtomicU64,
    pub(super) cancelled: AtomicU64,
    pub(super) refused: AtomicU64,
    pub(super) memory_full: AtomicBool,
    pub(super) memory_bytes: AtomicU64,
}

impl Shared {
    pub(super) fn stats(&self) -> Stats {
        Stats {
            in_flight: self.in_flight.load(Relaxed),
            served: self.served.load(Relaxed),
            shed: self.shed.load(Relaxed),
            cancelled: self.cancelled.load(Relaxed),
            refused_connections: self.refused.load(Relaxed),
        }
    }

    /// Takes a place for one request, or `None` when the server is full.
    pub(super) fn enter(&self) -> Option<Place<'_>> {
        if self.in_flight.fetch_add(1, Relaxed) >= self.limits.max_inflight {
            self.in_flight.fetch_sub(1, Relaxed);
            self.shed.fetch_add(1, Relaxed);
            return None;
        }
        Some(Place {
            shared: self,
            end: End::Cancelled,
        })
    }

    /// Whether ordinary work must be refused, so that essential work has room.
    pub(super) fn is_tight(&self) -> bool {
        let max = self.limits.max_inflight;
        self.memory_full.load(Relaxed) || self.in_flight.load(Relaxed) > max - max / 16
    }

    pub(super) fn check_memory(&self) {
        // An unreadable file must not stop the service.
        let memory = resident_memory();
        let full = memory
            .zip(self.limits.max_memory)
            .is_some_and(|(used, max)| used > max);
        self.memory_full.store(full, Relaxed);
        self.memory_bytes.store(memory.unwrap_or(0), Relaxed);
    }
}

/// Ends with the server.
pub(super) async fn watch_memory(shared: Weak<Shared>) {
    loop {
        sleep(Duration::from_millis(250)).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.check_memory();
    }
}

/// Memory of this process in RAM, in bytes.
pub(crate) fn resident_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

/// How a request ended.
pub(super) enum End {
    Served,
    /// Refused because of a limit.
    Shed,
    Cancelled,
}

/// One admitted request. Given back on drop, also when the task is aborted.
pub(super) struct Place<'a> {
    pub(super) shared: &'a Shared,
    pub(super) end: End,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.shared.in_flight.fetch_sub(1, Relaxed);
        let counter = match self.end {
            End::Served => &self.shared.served,
            End::Shed => &self.shared.shed,
            End::Cancelled => &self.shared.cancelled,
        };
        counter.fetch_add(1, Relaxed);
    }
}
