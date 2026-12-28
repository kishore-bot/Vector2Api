//! What one worker writes about itself, and readers merge.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use v2_studio_format::PartLine;
use v2_observe_wire::{Counts, Record, Span, Total};

/// The number of this form of the files and of the JSON answers.
pub(crate) const FORMAT: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub format: u32,
    pub pid: u32,
    pub started_ms: u64,
    pub written_ms: u64,
    pub app: String,
    pub sample_every: u64,
    pub slow_ms: u64,
    /// Records that no reader got: the ring was busy or ran over.
    pub lost: u64,
    /// Requests that run now, and the memory of the worker, when the engine says.
    #[serde(default)]
    pub in_flight: Option<u64>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Processor time of the worker since it started, when the engine says.
    #[serde(default)]
    pub cpu_ns: Option<u64>,
    /// `[written_ms, cpu_ns]` of the file before this one, so that one reading
    /// of the file gives a share of the processor.
    #[serde(default)]
    pub cpu_before: Option<[u64; 2]>,
    /// The shared cache of this worker: hits, misses, and calls that went on
    /// without its server. `None` without `[cache]`.
    #[serde(default)]
    pub cache: Option<[u64; 3]>,
    /// Calls of shared rates that the machine counted instead. `None` when the
    /// rates are not shared.
    #[serde(default)]
    pub rate_fallbacks: Option<u64>,
    pub bounds_ns: Vec<u64>,
    /// Since the start of the worker, all requests.
    pub totals: Vec<Total>,
    /// The last 60 seconds, by route.
    pub minute: Vec<Total>,
    /// Ten seconds each, the last ten minutes, all routes together.
    pub series: Vec<Point>,
    /// The newest kept requests.
    pub recent: Vec<Brief>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Point {
    pub start_s: u64,
    pub counts: Counts,
}

/// A kept request, its spans summed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Brief {
    pub sequence: u64,
    pub time_ms: u64,
    pub method: Option<String>,
    pub route: Option<String>,
    pub status: Option<u16>,
    pub outcome: String,
    pub ms: f64,
    pub slow: bool,
    /// The trace id in hex: what the log lines of the request call their id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The spans of the record, summed by kind and by where they lie.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartLine>,
}

fn parts(spans: &[Span]) -> Vec<PartLine> {
    let mut all: Vec<PartLine> = Vec::new();
    for span in spans {
        let outer = span.parent.and_then(|id| spans.iter().find(|one| one.id == id));
        let within = outer.map(|one| one.kind.as_str());
        let ms = span.duration_ns as f64 / 1e6;
        match all.iter_mut().find(|one| one.kind == span.kind && one.within.as_deref() == within) {
            Some(part) => part.ms += ms,
            None => all.push(PartLine { kind: span.kind.clone(), within: within.map(str::to_owned), ms }),
        }
    }
    all
}

impl Brief {
    pub(crate) fn of(record: Record) -> Self {
        Self {
            sequence: record.sequence,
            time_ms: record.ended_ns / 1_000_000,
            method: record.method,
            route: record.route,
            status: record.status,
            outcome: record.outcome,
            request_id: record.trace_id.map(|id| id.iter().map(|byte| format!("{byte:02x}")).collect()),
            ms: record.duration_ns as f64 / 1e6,
            slow: record.events.iter().any(|event| event.kind == "slow"),
            parts: parts(&record.spans),
        }
    }
}

/// The share of one core, in percent, that a process used between two readings.
/// `None` for no time between them, or a counter that went back: a new process.
pub(crate) fn percent(before: [u64; 2], after: [u64; 2]) -> Option<f64> {
    let time_ms = after[0].checked_sub(before[0]).filter(|time| *time > 0)?;
    let used_ns = after[1].checked_sub(before[1])?;
    Some(used_ns as f64 / (time_ms as f64 * 1e6) * 100.0)
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod part_tests {
    use v2_observe_wire::Span;

    #[test]
    fn spans_are_summed_by_kind_and_by_the_part_they_lie_in() {
        let span = |id, parent, kind: &str| Span { id, parent, kind: kind.into(), start_ns: 0, duration_ns: 1_000_000 };
        let spans = [span(1, None, "endpoint"), span(2, Some(1), "native"), span(3, Some(1), "native")];
        let found: Vec<_> = super::parts(&spans).into_iter().map(|one| (one.kind, one.within, one.ms)).collect();
        let native = ("native".to_owned(), Some("endpoint".to_owned()), 2.0);
        assert_eq!(found, [("endpoint".to_owned(), None, 1.0), native]);
    }
}
