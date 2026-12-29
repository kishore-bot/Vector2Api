//! What one request leaves behind: its spans, its events and their labels.

use std::sync::Arc;
use crate::parent::Parent;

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
