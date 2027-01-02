//! One reader of a flow with an operator (`derived.rs`). `_flows.next_item` asks it
//! for an item, as every other reader: `_take` gives one, or a future to wait for.
//! A read that is cancelled loses no item.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pyo3::exceptions::{PyRuntimeError, PyStopAsyncIteration, PyStopIteration, PyTypeError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use super::derived::{Op, WAITS};

/// Items without an answer before the other requests get a turn, such as those
/// that a filter drops.
const TURN: usize = 256;

struct Source {
    /// None: it has ended.
    reading: Option<Py<PyAny>>,
    /// What it waits for. It is asked again only when this is done.
    waits: Option<Py<PyAny>>,
}

/// What one reading holds. Taken out while Python runs, so no lock is held then.
struct Work {
    sources: Vec<Source>,
    /// The newest item of each source, for `combine`; the held one of `debounce`.
    latest: Vec<Option<Py<PyAny>>>,
    fresh: bool,
    /// When a held item goes.
    due: Option<Instant>,
    /// The source that `merge` looks at first, so that a busy one does not win.
    turn: usize,
}

#[derive(Default)]
struct Signal {
    /// The future of the read that waits.
    waiting: Mutex<Option<Py<PyAny>>>,
    /// A timer runs that will look again.
    timer: AtomicBool,
}

impl Signal {
    fn lock(&self) -> MutexGuard<'_, Option<Py<PyAny>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, py: Python<'_>) -> PyResult<()> {
        let waiting = self.lock().take();
        if let Some(future) = waiting
            && !done(future.bind(py))?
        {
            future.call_method1(py, intern!(py, "set_result"), (py.None(),))?;
        }
        Ok(())
    }
}

/// Called by the loop when a source has something, or when a time is over.
#[pyclass(frozen, module = "vector2._engine")]
struct Nudge {
    signal: Arc<Signal>,
    timer: bool,
}

#[pymethods]
impl Nudge {
    #[pyo3(signature = (*_of))]
    fn __call__(&self, py: Python<'_>, _of: &Bound<'_, PyTuple>) -> PyResult<()> {
        if self.timer {
            self.signal.timer.store(false, Relaxed);
        }
        self.signal.wake(py)
    }
}

/// One reader of a flow with an operator.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct FlowOfReading {
    op: Arc<Op>,
    /// None: a read runs at this moment.
    work: Mutex<Option<Work>>,
    signal: Arc<Signal>,
    closed: AtomicBool,
}

enum Look<'py> {
    Item(Bound<'py, PyAny>),
    Waits,
    Ended,
}

enum Next<'py> {
    Item(Bound<'py, PyAny>),
    /// Until a source has something, or this time is over.
    Waits(Option<Duration>),
    /// The others get a turn, then it goes on.
    Turn,
    Ended,
}

fn done(future: &Bound<'_, PyAny>) -> PyResult<bool> {
    future.call_method0(intern!(future.py(), "done"))?.is_truthy()
}

fn close_all(py: Python<'_>, sources: &mut Vec<Source>) {
    for source in sources.drain(..) {
        let Some(reading) = source.reading else { continue };
        // The read of a plain async iterator is a task of ours.
        if let Some(waits) = source.waits
            && !reading.bind(py).hasattr(intern!(py, "_take")).unwrap_or(true)
        {
            let _ = waits.call_method0(py, intern!(py, "cancel"));
        }
        if let Ok(Some(close)) = reading.bind(py).getattr_opt(intern!(py, "close"))
            && let Err(error) = close.call0()
        {
            error.write_unraisable(py, None);
        }
    }
}

impl Source {
    fn look<'py>(&mut self, py: Python<'py>, signal: &Arc<Signal>) -> PyResult<Look<'py>> {
        let Some(reading) = &self.reading else { return Ok(Look::Ended) };
        let reading = reading.bind(py);
        let own = reading.hasattr(intern!(py, "_take"))?;
        if let Some(waits) = &self.waits {
            if !done(waits.bind(py))? {
                return Ok(Look::Waits);
            }
            let waits = self.waits.take().map(|waits| waits.into_bound(py));
            if !own && let Some(task) = waits {
                return self.ended(py, task.call_method0(intern!(py, "result")));
            }
        }
        let waits = if own {
            let looked = reading.call_method0(intern!(py, "_take"));
            let (ready, value) = match looked.and_then(|looked| looked.extract::<(bool, Bound<'py, PyAny>)>()) {
                Ok(looked) => looked,
                Err(error) => return self.ended(py, Err(error)),
            };
            if ready {
                return Ok(Look::Item(value));
            }
            value
        } else {
            // An async iterator of Python, such as a flow of another service.
            let glue = py.import(intern!(py, "vector2._flows"))?;
            glue.call_method1(intern!(py, "read_ahead"), (reading,))?
        };
        let nudge = Nudge { signal: signal.clone(), timer: false };
        waits.call_method1(intern!(py, "add_done_callback"), (nudge,))?;
        self.waits = Some(waits.unbind());
        Ok(Look::Waits)
    }

    fn ended<'py>(&mut self, py: Python<'py>, got: PyResult<Bound<'py, PyAny>>) -> PyResult<Look<'py>> {
        match got {
            Ok(item) => Ok(Look::Item(item)),
            Err(error) if error.is_instance_of::<PyStopAsyncIteration>(py) => {
                self.reading = None;
                Ok(Look::Ended)
            }
            Err(error) => Err(error),
        }
    }
}

/// Calls the function of the app. What it raises never looks like the end.
fn applied<'py>(function: &Bound<'py, PyAny>, items: Bound<'py, PyTuple>, op: &str) -> PyResult<Bound<'py, PyAny>> {
    let py = function.py();
    let value = function.call1(items).map_err(|error| {
        if !error.is_instance_of::<PyStopAsyncIteration>(py) && !error.is_instance_of::<PyStopIteration>(py) {
            return error;
        }
        let told = PyRuntimeError::new_err(format!("the function of {op} raised {}", error.get_type(py)));
        told.set_cause(py, Some(error));
        told
    })?;
    if value.hasattr(intern!(py, "__await__"))? {
        if let Some(close) = value.getattr_opt(intern!(py, "close"))? {
            close.call0()?;
        }
        return Err(PyTypeError::new_err(format!("{op} {WAITS}")));
    }
    Ok(value)
}

impl Work {
    fn next<'py>(&mut self, py: Python<'py>, op: &Op, signal: &Arc<Signal>) -> PyResult<Next<'py>> {
        match op {
            Op::Map(function) => match self.sources[0].look(py, signal)? {
                Look::Item(item) => applied(function.bind(py), PyTuple::new(py, [item])?, op.name()).map(Next::Item),
                Look::Waits => Ok(Next::Waits(None)),
                Look::Ended => Ok(Next::Ended),
            },
            Op::Filter(function) => {
                for _ in 0..TURN {
                    let item = match self.sources[0].look(py, signal)? {
                        Look::Item(item) => item,
                        Look::Waits => return Ok(Next::Waits(None)),
                        Look::Ended => return Ok(Next::Ended),
                    };
                    let kept = applied(function.bind(py), PyTuple::new(py, [&item])?, op.name())?;
                    if kept.is_truthy()? {
                        return Ok(Next::Item(item));
                    }
                }
                Ok(Next::Turn)
            }
            Op::Debounce(quiet) => self.debounced(py, *quiet, signal),
            Op::Merge => {
                let count = self.sources.len();
                let mut open = false;
                for step in 0..count {
                    let at = (self.turn + step) % count;
                    match self.sources[at].look(py, signal)? {
                        Look::Item(item) => {
                            self.turn = (at + 1) % count;
                            return Ok(Next::Item(item));
                        }
                        Look::Waits => open = true,
                        Look::Ended => {}
                    }
                }
                Ok(if open { Next::Waits(None) } else { Next::Ended })
            }
            Op::Combine(function) => self.combined(py, function.bind(py), signal),
        }
    }

    fn debounced<'py>(&mut self, py: Python<'py>, quiet: Duration, signal: &Arc<Signal>) -> PyResult<Next<'py>> {
        for _ in 0..TURN {
            match self.sources[0].look(py, signal)? {
                Look::Item(item) => {
                    self.latest[0] = Some(item.unbind());
                    self.due = Some(Instant::now() + quiet);
                }
                // The last item is not lost: nothing comes after it.
                Look::Ended => return Ok(self.latest[0].take().map_or(Next::Ended, |item| Next::Item(item.into_bound(py)))),
                Look::Waits => {
                    let Some(due) = self.due.filter(|_| self.latest[0].is_some()) else {
                        return Ok(Next::Waits(None));
                    };
                    let left = due.saturating_duration_since(Instant::now());
                    if !left.is_zero() {
                        return Ok(Next::Waits(Some(left)));
                    }
                    let item = self.latest[0].take();
                    return Ok(item.map_or(Next::Waits(None), |item| Next::Item(item.into_bound(py))));
                }
            }
        }
        Ok(Next::Turn)
    }

    fn combined<'py>(
        &mut self,
        py: Python<'py>,
        function: &Bound<'py, PyAny>,
        signal: &Arc<Signal>,
    ) -> PyResult<Next<'py>> {
        let mut open = false;
        for (source, latest) in self.sources.iter_mut().zip(&mut self.latest) {
            // Only the newest counts: what waits already is taken at once.
            let mut left = TURN;
            loop {
                match source.look(py, signal)? {
                    Look::Item(item) => {
                        *latest = Some(item.unbind());
                        self.fresh = true;
                        left -= 1;
                        if left == 0 {
                            return Ok(Next::Turn);
                        }
                    }
                    Look::Waits => {
                        open = true;
                        break;
                    }
                    // Without an item of this one there will never be a pair.
                    Look::Ended if latest.is_none() => return Ok(Next::Ended),
                    Look::Ended => break,
                }
            }
        }
        let items: Option<Vec<_>> = self.latest.iter().map(|item| item.as_ref().map(|item| item.bind(py))).collect();
        match items {
            Some(items) if self.fresh => {
                let value = applied(function, PyTuple::new(py, items)?, "combine")?;
                self.fresh = false;
                Ok(Next::Item(value))
            }
            _ if open => Ok(Next::Waits(None)),
            _ => Ok(Next::Ended),
        }
    }
}

impl FlowOfReading {
    /// Readers of all sources, for the tenant here.
    pub(super) fn new(py: Python<'_>, flows: &[Py<PyAny>], op: Arc<Op>) -> PyResult<Self> {
        let mut sources = Vec::with_capacity(flows.len());
        for flow in flows {
            match flow.call_method0(py, intern!(py, "__aiter__")) {
                Ok(reading) => sources.push(Source { reading: Some(reading), waits: None }),
                Err(error) => {
                    close_all(py, &mut sources);
                    return Err(error);
                }
            }
        }
        let latest = flows.iter().map(|_| None).collect();
        let work = Work { sources, latest, fresh: false, due: None, turn: 0 };
        Ok(Self { op, work: Mutex::new(Some(work)), signal: Arc::default(), closed: AtomicBool::new(false) })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Work>> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The future of a read that waits. After `span` it looks again.
    fn waiting<'py>(&self, py: Python<'py>, span: Option<Duration>) -> PyResult<Bound<'py, PyAny>> {
        let running = py.import(intern!(py, "asyncio"))?.call_method0(intern!(py, "get_running_loop"))?;
        let future = running.call_method0(intern!(py, "create_future"))?;
        let old = self.signal.lock().replace(future.clone().unbind());
        drop(old);
        if let Some(span) = span
            && !self.signal.timer.swap(true, Relaxed)
        {
            // One timer at a time: an item that moves the time is seen when it is over.
            let nudge = Nudge { signal: self.signal.clone(), timer: true };
            running.call_method1(intern!(py, "call_later"), (span.as_secs_f64(), nudge))?;
        }
        Ok(future)
    }
}

#[pymethods]
impl FlowOfReading {
    fn __aiter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __anext__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        let glue = slf.py().import("vector2._flows")?;
        glue.call_method1("next_item", (slf,))
    }

    /// `(True, item)`, or `(False, future)` to wait for and look again.
    fn _take<'py>(&self, py: Python<'py>) -> PyResult<(bool, Bound<'py, PyAny>)> {
        const ONE: &str = "a reader of a flow takes one read at a time. Use aiter() again for a second one.";
        let older = self.signal.lock().as_ref().map(|one| one.clone_ref(py));
        if let Some(older) = older
            && !done(older.bind(py))?
        {
            return Err(PyRuntimeError::new_err(ONE));
        }
        let mut work = self.lock().take().ok_or_else(|| PyRuntimeError::new_err(ONE))?;
        let next = work.next(py, &self.op, &self.signal);
        // An error ends the loop of the reader, and so do the end and a `close` from
        // inside a function of the app.
        if self.closed.load(Relaxed) || !matches!(next, Ok(Next::Item(_) | Next::Waits(_) | Next::Turn)) {
            close_all(py, &mut work.sources);
            work.sources.extend((0..work.latest.len()).map(|_| Source { reading: None, waits: None }));
        }
        *self.lock() = Some(work);
        match next? {
            Next::Item(item) => Ok((true, item)),
            Next::Waits(span) => self.waiting(py, span).map(|future| (false, future)),
            Next::Turn => {
                let future = self.waiting(py, None)?;
                let nudge = Nudge { signal: self.signal.clone(), timer: false };
                future.call_method0(intern!(py, "get_loop"))?.call_method1(intern!(py, "call_soon"), (nudge,))?;
                Ok((false, future))
            }
            Next::Ended => Err(PyStopAsyncIteration::new_err(())),
        }
    }

    /// As an async generator has it: `_loop.pump` ends with this.
    fn aclose<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        slf.py().import("vector2._flows")?.call_method1("close", (slf,))
    }

    /// How many events its sources lost because this reader was too slow.
    #[getter]
    fn missed(&self, py: Python<'_>) -> PyResult<u64> {
        let readings: Vec<_> = match &*self.lock() {
            Some(work) => work.sources.iter().filter_map(|one| one.reading.as_ref().map(|one| one.clone_ref(py))).collect(),
            None => Vec::new(),
        };
        let mut missed = 0;
        for reading in readings {
            if let Some(more) = reading.bind(py).getattr_opt(intern!(py, "missed"))? {
                missed += more.extract::<u64>()?;
            }
        }
        Ok(missed)
    }

    /// Ends this reader and those of its sources. A read that waits gets the end.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        self.closed.store(true, Relaxed);
        let work = self.lock().take();
        if let Some(mut work) = work {
            close_all(py, &mut work.sources);
            work.sources.extend((0..work.latest.len()).map(|_| Source { reading: None, waits: None }));
            work.latest.iter_mut().for_each(|item| *item = None);
            *self.lock() = Some(work);
        }
        self.signal.wake(py)
    }
}
