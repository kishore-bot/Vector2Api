//! Reads `[last, lost, records, about]` of `engine.pulse/1`.

use serde::{Deserialize, Serialize};
use v2_sdk::{Error, Val};

use crate::counts::{CLASSES, Counts, Total};

/// One kept request. It holds no body, query, header or user name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub sequence: u64,
    pub method: Option<String>,
    pub route: Option<String>,
    pub status: Option<u16>,
    pub outcome: String,
    pub ended_ns: u64,
    pub duration_ns: u64,
    /// A keyed hash, never the name of the tenant.
    pub tenant: Option<u64>,
    /// The trace of a trusted caller: its id, its span and its flags.
    pub trace_id: Option<Vec<u8>>,
    pub parent_span: Option<Vec<u8>>,
    pub flags: u8,
    pub spans: Vec<Span>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub id: u16,
    pub parent: Option<u16>,
    pub kind: String,
    pub start_ns: u64,
    pub duration_ns: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub parent: Option<u16>,
    pub kind: String,
    pub at_ns: u64,
}

/// What one worker recorded, beside the records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    pub app: String,
    pub sample_every: u64,
    pub slow_ms: u64,
    /// Records that the ring could not take.
    pub dropped: u64,
    pub bounds_ns: Vec<u64>,
    pub totals: Vec<Total>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    /// The cursor for the next ask.
    pub last: u64,
    /// Records that the ring gave up before this reader saw them.
    pub lost: u64,
    pub records: Vec<Record>,
    pub about: About,
}

fn unknown() -> Error {
    Error::failed("pulse_form", "engine.pulse/1 answered in an unknown form. Update vector2api and the module.")
}

fn list<const N: usize>(value: Val) -> Result<[Val; N], Error> {
    match value {
        Val::List(items) => items.try_into().map_err(|_| unknown()),
        _ => Err(unknown()),
    }
}

fn items<T>(value: Val, read: impl Fn(Val) -> Result<T, Error>) -> Result<Vec<T>, Error> {
    match value {
        Val::List(items) => items.into_iter().map(read).collect(),
        _ => Err(unknown()),
    }
}

fn number(value: Val) -> Result<u64, Error> {
    match value {
        Val::Int(number) => u64::try_from(number).map_err(|_| unknown()),
        _ => Err(unknown()),
    }
}

fn small<T: TryFrom<u64>>(value: Val) -> Result<T, Error> {
    T::try_from(number(value)?).map_err(|_| unknown())
}

fn text(value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) => Ok(text),
        _ => Err(unknown()),
    }
}

fn bytes(value: Val) -> Result<Vec<u8>, Error> {
    match value {
        Val::Bytes(bytes) => Ok(bytes),
        _ => Err(unknown()),
    }
}

fn maybe<T>(value: Val, read: impl Fn(Val) -> Result<T, Error>) -> Result<Option<T>, Error> {
    match value {
        Val::Null => Ok(None),
        value => read(value).map(Some),
    }
}

impl Batch {
    /// # Errors
    /// The engine and the module are of different versions.
    pub fn read(value: Val) -> Result<Self, Error> {
        let [last, lost, records, about] = list(value)?;
        Ok(Self {
            last: number(last)?,
            lost: number(lost)?,
            records: items(records, record)?,
            about: self::about(about)?,
        })
    }
}

fn record(value: Val) -> Result<Record, Error> {
    let [sequence, method, route, status, outcome, ended, duration, tenant, trace, parent, flags, spans, events] =
        list(value)?;
    Ok(Record {
        sequence: number(sequence)?,
        method: maybe(method, text)?,
        route: maybe(route, text)?,
        status: maybe(status, small)?,
        outcome: text(outcome)?,
        ended_ns: number(ended)?,
        duration_ns: number(duration)?,
        tenant: match tenant {
            // A hash: its bits matter, not its sign.
            Val::Int(bits) => Some(bits as u64),
            Val::Null => None,
            _ => return Err(unknown()),
        },
        trace_id: maybe(trace, bytes)?,
        parent_span: maybe(parent, bytes)?,
        flags: maybe(flags, small)?.unwrap_or(0),
        spans: items(spans, |value| {
            let [id, parent, kind, start, duration] = list(value)?;
            Ok(Span {
                id: small(id)?,
                parent: maybe(parent, small)?,
                kind: text(kind)?,
                start_ns: number(start)?,
                duration_ns: number(duration)?,
            })
        })?,
        events: items(events, |value| {
            let [parent, kind, at] = list(value)?;
            Ok(Event { parent: maybe(parent, small)?, kind: text(kind)?, at_ns: number(at)? })
        })?,
    })
}

fn about(value: Val) -> Result<About, Error> {
    let [app, sample_every, slow_ms, dropped, bounds, totals] = list(value)?;
    Ok(About {
        app: maybe(app, text)?.unwrap_or_default(),
        sample_every: number(sample_every)?,
        slow_ms: number(slow_ms)?,
        dropped: number(dropped)?,
        bounds_ns: items(bounds, number)?,
        totals: items(totals, |value| {
            let [method, route, status, classes, slow, sum, buckets] = list(value)?;
            let classes: [u64; CLASSES] = items(classes, number)?.try_into().map_err(|_| unknown())?;
            Ok(Total {
                method: text(method)?,
                route: text(route)?,
                status: small(status)?,
                counts: Counts {
                    classes,
                    slow: number(slow)?,
                    sum_ns: number(sum)?,
                    buckets: items(buckets, number)?,
                },
            })
        })?,
    })
}
