//! `flow.map(...)`, `.filter(...)`, `.debounce(...)`, `merge(...)` and
//! `combine(...)`: a flow made from others. It is only a recipe, as the injected
//! flow is: each `aiter` makes readers of its sources for the tenant of the request.
//!
//! The readers are in `derived_reading.rs`.

use std::sync::Arc;
use std::time::Duration;

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;

use super::derived_reading::FlowOfReading;

const MOST_SOURCES: usize = 32;
/// Operators on operators: each is a call inside a call.
const MOST_DEEP: u8 = 32;
/// An hour of quiet at most.
const MOST_QUIET: f64 = 3600.0;

pub(super) enum Op {
    Map(Py<PyAny>),
    Filter(Py<PyAny>),
    Debounce(Duration),
    Merge,
    Combine(Py<PyAny>),
}

impl Op {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Map(_) => "map",
            Self::Filter(_) => "filter",
            Self::Debounce(_) => "debounce",
            Self::Merge => "merge",
            Self::Combine(_) => "combine",
        }
    }
}

/// A flow with an operator.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct FlowOf {
    sources: Vec<Py<PyAny>>,
    op: Arc<Op>,
    deep: u8,
}

/// A plain function: what it gives is the item, so nobody would await it.
fn plain(function: &Bound<'_, PyAny>, op: &str) -> PyResult<Py<PyAny>> {
    let py = function.py();
    if !function.is_callable() {
        return Err(PyTypeError::new_err(format!("{op} takes a function, such as `lambda item: ...`")));
    }
    let inspect = py.import(intern!(py, "inspect"))?;
    for kind in [intern!(py, "iscoroutinefunction"), intern!(py, "isasyncgenfunction")] {
        if inspect.call_method1(kind, (function,))?.is_truthy()? {
            return Err(PyTypeError::new_err(format!("{op} {WAITS}")));
        }
    }
    Ok(function.clone().unbind())
}

pub(super) const WAITS: &str = "takes a plain def, not an async one. To await for each item, loop over the flow with `async for`";

fn made(sources: Vec<Bound<'_, PyAny>>, op: Op) -> PyResult<FlowOf> {
    let mut deep = 0;
    for source in &sources {
        if !source.hasattr(intern!(source.py(), "__aiter__"))? {
            return Err(PyTypeError::new_err(format!(
                "{} takes flows, not a {}",
                op.name(),
                source.get_type().name()?
            )));
        }
        if let Ok(inner) = source.cast::<FlowOf>() {
            deep = deep.max(inner.get().deep);
        }
    }
    if deep >= MOST_DEEP {
        return Err(PyValueError::new_err(format!("a flow has at most {MOST_DEEP} operators on each other")));
    }
    let sources = sources.into_iter().map(Bound::unbind).collect();
    Ok(FlowOf { sources, op: Arc::new(op), deep: deep + 1 })
}

pub(super) fn map(flow: &Bound<'_, PyAny>, function: &Bound<'_, PyAny>) -> PyResult<FlowOf> {
    made(vec![flow.clone()], Op::Map(plain(function, "map")?))
}

pub(super) fn filter(flow: &Bound<'_, PyAny>, function: &Bound<'_, PyAny>) -> PyResult<FlowOf> {
    made(vec![flow.clone()], Op::Filter(plain(function, "filter")?))
}

pub(super) fn debounce(flow: &Bound<'_, PyAny>, seconds: f64) -> PyResult<FlowOf> {
    // Not a number is refused too.
    if !(seconds > 0.0 && seconds <= MOST_QUIET) {
        return Err(PyValueError::new_err(format!("debounce takes seconds, more than 0 and at most {MOST_QUIET}")));
    }
    made(vec![flow.clone()], Op::Debounce(Duration::from_secs_f64(seconds)))
}

/// One operator on any flow, for a flow that Python makes (`_remote.RemoteFlow`).
#[pyfunction]
pub(crate) fn flow_with(flow: &Bound<'_, PyAny>, op: &str, value: &Bound<'_, PyAny>) -> PyResult<FlowOf> {
    match op {
        "map" => map(flow, value),
        "filter" => filter(flow, value),
        _ => debounce(flow, value.extract()?),
    }
}

fn several(flows: &[Bound<'_, PyAny>], op: &str) -> PyResult<()> {
    if (2..=MOST_SOURCES).contains(&flows.len()) {
        return Ok(());
    }
    Err(PyTypeError::new_err(format!("{op} takes 2 to {MOST_SOURCES} flows, not {}", flows.len())))
}

/// The items of all these flows, as they come.
#[pyfunction]
#[pyo3(signature = (*flows))]
pub(crate) fn merge(flows: Vec<Bound<'_, PyAny>>) -> PyResult<FlowOf> {
    several(&flows, "merge")?;
    made(flows, Op::Merge)
}

/// `function(a, b, ...)` of the newest item of each flow, each time one is new.
#[pyfunction]
#[pyo3(signature = (*flows))]
pub(crate) fn combine(mut flows: Vec<Bound<'_, PyAny>>) -> PyResult<FlowOf> {
    let function = flows.pop();
    let function = function.filter(|last| !last.hasattr("__aiter__").unwrap_or(false)).ok_or_else(|| {
        PyTypeError::new_err("combine takes the flows and then a function: combine(prices, stock, to_offer)")
    })?;
    several(&flows, "combine")?;
    made(flows, Op::Combine(plain(&function, "combine")?))
}

#[pymethods]
impl FlowOf {
    /// Its items are made here, one by one, so a `@stream` cannot leave them to the
    /// network thread (`_loop.scoped`).
    #[classattr]
    fn remote() -> bool {
        true
    }

    fn __aiter__(&self, py: Python<'_>) -> PyResult<FlowOfReading> {
        FlowOfReading::new(py, &self.sources, self.op.clone())
    }

    fn map(slf: &Bound<'_, Self>, function: &Bound<'_, PyAny>) -> PyResult<Self> {
        map(slf.as_any(), function)
    }

    fn filter(slf: &Bound<'_, Self>, function: &Bound<'_, PyAny>) -> PyResult<Self> {
        filter(slf.as_any(), function)
    }

    fn debounce(slf: &Bound<'_, Self>, seconds: f64) -> PyResult<Self> {
        debounce(slf.as_any(), seconds)
    }

    /// As the injected flow: `anext` needs a reader of its own.
    fn __anext__(&self) -> PyResult<()> {
        Err(PyTypeError::new_err("Get a reader first: items = aiter(flow), then anext(items)."))
    }
}
