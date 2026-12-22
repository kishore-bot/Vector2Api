//! Python access to bounded execution records and the current request trace.

use std::sync::Arc;
use std::time::Duration;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_core::pulse::{self, EventKind, Outcome, Record, Snapshot, SpanKind};

#[pyclass(module = "vector2._native")]
pub(crate) struct Pulse(pub Arc<pulse::Pulse>);

#[pymethods]
impl Pulse {
    #[new]
    fn new(capacity: usize, sample_every: u64, slow_ms: u64) -> PyResult<Self> {
        let pulse = pulse::Pulse::new(capacity, sample_every, Duration::from_millis(slow_ms))
            .ok_or_else(|| PyValueError::new_err("Pulse capacity is out of range"))?;
        Ok(Self(Arc::new(pulse)))
    }

    /// Returns retained records published after the given sequence.
    #[pyo3(signature = (after=0))]
    fn records<'py>(&self, py: Python<'py>, after: u64) -> PyResult<Vec<Bound<'py, PyDict>>> {
        self.0
            .records_after(after)
            .records
            .into_iter()
            .map(|record| record_dict(py, record))
            .collect()
    }

    /// Returns retained records and cumulative loss counters from one snapshot.
    #[pyo3(signature = (after=0))]
    fn snapshot<'py>(&self, py: Python<'py>, after: u64) -> PyResult<Bound<'py, PyDict>> {
        let Snapshot {
            records,
            dropped,
            overwritten,
        } = self.0.records_after(after);
        let records = records
            .into_iter()
            .map(|record| record_dict(py, record))
            .collect::<PyResult<Vec<_>>>()?;
        let result = stats_dict(py, dropped, overwritten)?;
        result.set_item("records", records)?;
        Ok(result)
    }

    /// Returns counters for records dropped or overwritten.
    fn stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let snapshot = self.0.records_after(u64::MAX);
        stats_dict(py, snapshot.dropped, snapshot.overwritten)
    }

    /// Begins a sampled job record without request values.
    fn start_job(&self, name: &str) -> JobRecord {
        JobRecord(Some(self.0.start_job(name)))
    }
}

#[pyclass(module = "vector2._native")]
struct JobRecord(Option<pulse::Request>);

#[pymethods]
impl JobRecord {
    fn trace(&self) -> PyResult<Trace> {
        self.0
            .as_ref()
            .map(|record| Trace::new(record.trace().clone(), None))
            .ok_or_else(|| PyValueError::new_err("The job record already finished"))
    }

    fn finish(&mut self, outcome: &str) -> PyResult<()> {
        let outcome = match outcome {
            "completed" => Outcome::Completed,
            "deadline" => Outcome::Deadline,
            "cancelled" => Outcome::Cancelled,
            "error" => Outcome::Error,
            _ => return Err(PyValueError::new_err("Use a supported job outcome")),
        };
        if let Some(record) = self.0.take() {
            record.finish(None, outcome);
        }
        Ok(())
    }
}

fn stats_dict(py: Python<'_>, dropped: u64, overwritten: u64) -> PyResult<Bound<'_, PyDict>> {
    let result = PyDict::new(py);
    result.set_item("dropped", dropped)?;
    result.set_item("overwritten", overwritten)?;
    Ok(result)
}

fn record_dict(py: Python<'_>, record: Record) -> PyResult<Bound<'_, PyDict>> {
    let item = PyDict::new(py);
    item.set_item("id", record.id)?;
    item.set_item("sequence", record.sequence)?;
    item.set_item("route", record.route.as_deref())?;
    item.set_item("status", record.status)?;
    item.set_item("outcome", record.outcome.as_str())?;
    item.set_item("duration_ns", record.duration_ns)?;
    item.set_item("tenant", record.tenant)?;
    item.set_item("memory_bytes", record.memory_bytes)?;
    item.set_item("in_flight", record.in_flight)?;
    let spans = record
        .spans
        .into_iter()
        .map(|span| {
            let item = PyDict::new(py);
            item.set_item("id", span.id)?;
            item.set_item("parent", span.parent)?;
            item.set_item("kind", span.kind.as_str())?;
            item.set_item("start_ns", span.start_ns)?;
            item.set_item("duration_ns", span.duration_ns)?;
            Ok(item)
        })
        .collect::<PyResult<Vec<_>>>()?;
    let events = record
        .events
        .into_iter()
        .map(|event| {
            let item = PyDict::new(py);
            item.set_item("parent", event.parent)?;
            item.set_item("kind", event.kind.as_str())?;
            item.set_item("at_ns", event.at_ns)?;
            Ok(item)
        })
        .collect::<PyResult<Vec<_>>>()?;
    item.set_item("spans", spans)?;
    item.set_item("events", events)?;
    Ok(item)
}

#[pyclass(module = "vector2._native")]
#[derive(Clone)]
pub(crate) struct Trace {
    inner: Arc<pulse::Trace>,
    endpoint: Option<u16>,
}

impl Trace {
    pub(crate) fn new(inner: Arc<pulse::Trace>, endpoint: Option<u16>) -> Self {
        Self { inner, endpoint }
    }

    pub(crate) fn step(&self, kind: SpanKind) -> pulse::Span {
        self.inner.span(kind, self.endpoint)
    }

    pub(crate) fn note(&self, kind: EventKind) {
        self.inner.event(kind, self.endpoint);
    }
}

#[pymethods]
impl Trace {
    /// Starts a span within the current request.
    #[pyo3(signature = (kind, parent=None))]
    fn span(&self, kind: &str, parent: Option<u16>) -> PyResult<Span> {
        let kind = match kind {
            "validation" => SpanKind::Validation,
            "endpoint" => SpanKind::Endpoint,
            "database" => SpanKind::Database,
            "cache" => SpanKind::Cache,
            "outside" => SpanKind::Outside,
            "file" => SpanKind::File,
            "lock_wait" => SpanKind::LockWait,
            "manual" => SpanKind::Manual,
            "job" => SpanKind::Job,
            "event" => SpanKind::Event,
            _ => return Err(PyValueError::new_err("Use a supported Pulse span kind")),
        };
        Ok(Span(Some(self.inner.span(kind, parent.or(self.endpoint)))))
    }

    /// Records a marker without storing label text.
    #[pyo3(signature = (parent=None))]
    fn mark(&self, parent: Option<u16>) {
        self.inner.event(EventKind::Mark, parent.or(self.endpoint));
    }

    /// Records an event from the runtime's fixed vocabulary.
    #[pyo3(signature = (kind, parent=None))]
    fn event(&self, kind: &str, parent: Option<u16>) -> PyResult<()> {
        let kind = match kind {
            "retry" => EventKind::Retry,
            "slow_query" => EventKind::SlowQuery,
            _ => return Err(PyValueError::new_err("Use a supported Pulse event kind")),
        };
        self.inner.event(kind, parent.or(self.endpoint));
        Ok(())
    }
}

#[pyclass(module = "vector2._native")]
struct Span(Option<pulse::Span>);

#[pymethods]
impl Span {
    /// Returns the span's ID for use by child steps.
    #[getter]
    fn id(&self) -> Option<u16> {
        self.0.as_ref().and_then(pulse::Span::id)
    }

    /// Completes the span, if still open.
    fn finish(&mut self) {
        drop(self.0.take());
    }
}
