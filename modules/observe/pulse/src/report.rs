//! The workers together, as `pulse.read/1`, the command and the dashboard see them.

use std::collections::BTreeMap;

use serde::Serialize;
use v2_observe_wire::{Counts, Total};

use crate::history::SLOT_S;
use crate::snapshot::{Brief, FORMAT, Snapshot, percent};

#[derive(Debug, Serialize)]
pub(crate) struct Numbers {
    pub requests: u64,
    pub errors: u64,
    pub client_errors: u64,
    pub cancelled: u64,
    pub slow: u64,
    /// `None` without requests: what is not measured is not shown.
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
}

impl Numbers {
    pub(crate) fn of(counts: &Counts, bounds_ns: &[u64]) -> Self {
        Self {
            requests: counts.requests(),
            errors: counts.errors(),
            client_errors: counts.classes[2],
            cancelled: counts.classes[4],
            slow: counts.slow,
            p50_ms: counts.percentile_ms(bounds_ns, 0.50),
            p95_ms: counts.percentile_ms(bounds_ns, 0.95),
            p99_ms: counts.percentile_ms(bounds_ns, 0.99),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Route {
    pub method: String,
    pub route: String,
    #[serde(flatten)]
    pub numbers: Numbers,
}

#[derive(Debug, Serialize)]
pub(crate) struct Slot {
    pub start_s: u64,
    #[serde(flatten)]
    pub numbers: Numbers,
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub format: u32,
    pub app: String,
    pub workers: usize,
    pub slow_ms: u64,
    pub sample_every: u64,
    /// Kept requests that no reader got. The counts above do not lose any.
    pub lost: u64,
    /// Requests that run now and the memory of all workers. `None`: not said.
    pub in_flight: Option<u64>,
    pub memory_bytes: Option<u64>,
    /// Processor of all workers between their last two files: 100 is one core.
    pub cpu_percent: Option<f64>,
    /// Hits, misses and fallbacks of the shared cache, of all workers.
    pub cache: Option<[u64; 3]>,
    /// Shared rates that a machine counted instead, of all workers.
    pub rate_fallbacks: Option<u64>,
    pub minute: Numbers,
    pub per_second: f64,
    /// Since the workers started, the busiest route first.
    pub routes: Vec<Route>,
    pub series: Vec<Slot>,
    pub recent: Vec<Brief>,
}

/// The sum of what the workers say; `None` when none says it.
pub(crate) fn sum(values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    values.flatten().reduce(u64::saturating_add)
}

/// Sums the totals of the workers by route.
pub(crate) fn merged<'a>(totals: impl Iterator<Item = &'a Total>) -> BTreeMap<(String, String), Counts> {
    let mut sum: BTreeMap<(String, String), Counts> = BTreeMap::new();
    for total in totals {
        sum.entry((total.method.clone(), total.route.clone())).or_default().add(&total.counts);
    }
    sum
}

pub(crate) fn of(workers: &[Snapshot], now_ms: u64) -> Report {
    let first = workers.first();
    let bounds: &[u64] = first.map_or(&[], |one| &one.bounds_ns);
    let mut minute = Counts::default();
    workers.iter().flat_map(|one| &one.minute).for_each(|total| minute.add(&total.counts));
    let mut routes: Vec<Route> = merged(workers.iter().flat_map(|one| &one.totals))
        .into_iter()
        .map(|((method, route), counts)| Route { method, route, numbers: Numbers::of(&counts, bounds) })
        .collect();
    routes.sort_by_key(|one| std::cmp::Reverse(one.numbers.requests));
    let mut slots: BTreeMap<u64, Counts> = BTreeMap::new();
    for point in workers.iter().flat_map(|one| &one.series) {
        slots.entry(point.start_s).or_default().add(&point.counts);
    }
    // The minute starts at a slot, and not before the first worker did.
    let from = (now_ms / 1000).saturating_sub(60);
    let from_ms = (from - from % SLOT_S + SLOT_S) * 1000;
    let started = workers.iter().map(|one| one.started_ms).min().unwrap_or(now_ms);
    let seconds = (now_ms.saturating_sub(from_ms.max(started)) as f64 / 1000.0).max(1.0);
    let mut recent: Vec<Brief> = workers.iter().flat_map(|one| one.recent.iter().cloned()).collect();
    recent.sort_by_key(|one| one.time_ms);
    recent.drain(..recent.len().saturating_sub(crate::collect::RECENT));
    Report {
        format: FORMAT,
        app: first.map(|one| one.app.clone()).unwrap_or_default(),
        workers: workers.len(),
        slow_ms: first.map_or(0, |one| one.slow_ms),
        sample_every: first.map_or(0, |one| one.sample_every),
        lost: workers.iter().map(|one| one.lost).sum(),
        in_flight: sum(workers.iter().map(|one| one.in_flight)),
        memory_bytes: sum(workers.iter().map(|one| one.memory_bytes)),
        cpu_percent: workers
            .iter()
            .filter_map(|one| percent(one.cpu_before?, [one.written_ms, one.cpu_ns?]))
            .reduce(|sum, one| sum + one),
        cache: workers.iter().filter_map(|one| one.cache).reduce(|a, b| [a[0] + b[0], a[1] + b[1], a[2] + b[2]]),
        rate_fallbacks: sum(workers.iter().map(|one| one.rate_fallbacks)),
        per_second: minute.requests() as f64 / seconds,
        minute: Numbers::of(&minute, bounds),
        routes,
        series: slots.into_iter().map(|(start_s, counts)| Slot { start_s, numbers: Numbers::of(&counts, bounds) }).collect(),
        recent,
    }
}
