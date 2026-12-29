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
    /// The id of the server span, when other services were told it.
    pub span_id: Option<Vec<u8>>,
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
    /// Requests that run now, and the memory of the process in bytes. They
    /// follow the other values, so they are `None` from an older engine.
    pub in_flight: Option<u64>,
    pub memory_bytes: Option<u64>,
    /// Rates counted on the machine because the shared server could not say.
    /// `None` when rates are not shared.
    pub rate_fallbacks: Option<u64>,
    /// Processor time of the process since it started, in nanoseconds. A reader
    /// makes a share from two readings of one process.
    pub cpu_ns: Option<u64>,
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
        let Val::List(mut values) = value else {
            return Err(unknown());
        };
        // Values after the known ones are of a newer engine.
        let mut more = values.split_off(values.len().min(4)).into_iter();
        let [last, lost, records, about] = list(Val::List(values))?;
        let (in_flight, memory_bytes) = match more.next() {
            Some(now) => {
                let [in_flight, memory] = list(now)?;
                (maybe(in_flight, number)?, maybe(memory, number)?)
            }
            None => (None, None),
        };
        let rate_fallbacks = match more.next() {
            Some(count) => maybe(count, number)?,
            None => None,
        };
        let cpu_ns = match more.next() {
            Some(time) => maybe(time, number)?,
            None => None,
        };
        Ok(Self {
            cpu_ns,
            rate_fallbacks,
            last: number(last)?,
            lost: number(lost)?,
            records: items(records, record)?,
            about: self::about(about)?,
            in_flight,
            memory_bytes,
        })
    }
}

fn record(value: Val) -> Result<Record, Error> {
    let Val::List(mut values) = value else {
        return Err(unknown());
    };
    // Values after the known ones are of a newer engine.
    let span = values.split_off(values.len().min(13)).into_iter().next();
    let [sequence, method, route, status, outcome, ended, duration, tenant, trace, parent, flags, spans, events] =
        list(Val::List(values))?;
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
        span_id: match span {
            Some(span) => maybe(span, bytes)?,
            None => None,
        },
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

#[cfg(test)]
mod tests {
    use v2_sdk::Val;

    use super::Batch;

    fn answer(more: Vec<Val>) -> Batch {
        let none = || Val::List(Vec::new());
        let zero = || Val::Int(0);
        let about = Val::List(vec![Val::Null, zero(), zero(), zero(), none(), none()]);
        let mut values = vec![Val::Int(7), zero(), none(), about];
        values.extend(more);
        Batch::read(Val::List(values)).expect("a known form")
    }

    #[test]
    fn the_live_numbers_are_optional_and_later_values_are_left() {
        let old = answer(Vec::new());
        assert_eq!((old.last, old.in_flight, old.memory_bytes), (7, None, None));
        let new = answer(vec![Val::List(vec![Val::Int(3), Val::Int(4096)])]);
        assert_eq!((new.in_flight, new.memory_bytes), (Some(3), Some(4096)));
        let unread = answer(vec![Val::List(vec![Val::Int(3), Val::Null]), Val::Int(1)]);
        assert_eq!((unread.in_flight, unread.memory_bytes), (Some(3), None));
        assert_eq!((new.rate_fallbacks, unread.rate_fallbacks), (None, Some(1)));
        // An older engine says nothing of the processor time.
        assert_eq!((old.cpu_ns, new.cpu_ns, unread.cpu_ns), (None, None, None));
    }

    #[test]
    fn the_processor_time_is_after_what_an_older_reader_knows() {
        // The pair of the live numbers keeps its two values, which old readers ask for.
        let now = Val::List(vec![Val::Int(3), Val::Int(4096)]);
        let batch = answer(vec![now, Val::Null, Val::Int(5_000_000)]);
        assert_eq!((batch.in_flight, batch.memory_bytes, batch.rate_fallbacks), (Some(3), Some(4096), None));
        assert_eq!(batch.cpu_ns, Some(5_000_000));
    }
}
