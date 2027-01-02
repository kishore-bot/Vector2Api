//! The threads of `@on(blocking)` and `@on(cpu)`: plain Python code runs there, so
//! the asyncio thread goes on with the other requests. A pool has its threads, a
//! queue with a limit, and nothing at all until its first call.
//!
//! No lock of a pool is held while Python is asked for something.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PyStopIteration};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use pyo3::intern;
use v2_config::PoolSettings;

use crate::errors::stop;

/// How many calls may wait for each thread. More are answered with 503.
const WAITING: usize = 8;
/// A thread without work ends after this time.
const IDLE: Duration = Duration::from_secs(60);

thread_local! {
    static HERE: Cell<bool> = const { Cell::new(false) };
}

/// Whether this is a thread of a pool. There is no asyncio loop on it.
pub(crate) fn here() -> bool {
    HERE.get()
}

struct Job {
    function: Py<PyAny>,
    args: Py<PyTuple>,
    named: Option<Py<PyDict>>,
    /// The context of the caller: who asks, and the id of the log lines.
    context: Py<PyAny>,
    event_loop: Py<PyAny>,
    future: Py<PyAny>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    threads: usize,
    idle: usize,
    /// Calls that run now.
    running: usize,
    /// Another app of this process has started: end when the queue is empty.
    closed: bool,
}

struct Pool {
    name: &'static str,
    size: usize,
    state: Mutex<State>,
    news: Condvar,
}

/// The pools of the app that runs. Of the last one that started, as an app is one
/// process outside tests.
struct Pools {
    blocking: Arc<Pool>,
    cpu: Arc<Pool>,
}

static POOLS: Mutex<Option<Pools>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pools {
    fn new(sizes: PoolSettings) -> Self {
        let pool = |name, size| {
            Arc::new(Pool { name, size, state: Mutex::default(), news: Condvar::new() })
        };
        Self { blocking: pool("blocking", sizes.blocking), cpu: pool("cpu", sizes.cpu) }
    }
}

/// The sizes of the app that starts. Threads of the app before end by themselves.
pub(crate) fn open(sizes: PoolSettings) {
    let before = lock(&POOLS).replace(Pools::new(sizes));
    for pool in before.into_iter().flat_map(|old| [old.blocking, old.cpu]) {
        lock(&pool.state).closed = true;
        pool.news.notify_all();
    }
}

/// `on(blocking)`: waits for the function that it stands on.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct OnPool(&'static str);

#[pyfunction]
pub(crate) fn on_pool(pool: &Bound<'_, PyAny>) -> PyResult<OnPool> {
    let name = pool.getattr_opt(intern!(pool.py(), "name"))?.and_then(|name| name.extract::<String>().ok());
    match name.as_deref() {
        Some("blocking") => Ok(OnPool("blocking")),
        Some("cpu") => Ok(OnPool("cpu")),
        _ => stop!("Write @on(blocking) or @on(cpu), with `from vector2 import blocking, cpu, on`."),
    }
}

#[pymethods]
impl OnPool {
    /// Only a normal `def` can run in a thread. The rest is refused here, at the import.
    fn __call__<'py>(&self, function: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let (py, pool) = (function.py(), self.0);
        let place = match function.getattr_opt("__qualname__")? {
            Some(name) => name.str()?.to_string_lossy().into_owned(),
            None => function.repr()?.to_string_lossy().into_owned(),
        };
        let inspect = py.import("inspect")?;
        let is = |what: &str| inspect.call_method1(what, (function,))?.is_truthy();
        if !is("isfunction")? {
            stop!("@on({pool}) stands above a def, and {place} is none.");
        }
        if function.hasattr("__vector_direct__")? || function.hasattr("__vector_declared__")? {
            stop!("{place} has @db, so the database runs it, never a thread. Remove @on({pool}).");
        }
        if is("iscoroutinefunction")? || is("isasyncgenfunction")? {
            stop!(
                "{place} is an async def, so it does not need @on({pool}). Remove it, or make the slow part a \
                 normal def of its own."
            );
        }
        if is("isgeneratorfunction")? {
            stop!("{place} has a yield, which @on({pool}) cannot run. Return a list.");
        }
        // Only Python can wait, so what waits is there.
        py.import("vector2._scopes")?.call_method1("in_pool", (pool, function))
    }
}

/// Runs `function` on a thread of the pool. Gives the future of its answer.
#[pyfunction]
pub(crate) fn pool_run<'py>(
    py: Python<'py>,
    pool: &str,
    function: Bound<'py, PyAny>,
    args: Bound<'py, PyTuple>,
    named: Option<Bound<'py, PyDict>>,
) -> PyResult<Bound<'py, PyAny>> {
    if here() {
        return Err(PyRuntimeError::new_err(NO_LOOP));
    }
    let pool = {
        let mut pools = lock(&POOLS);
        let pools = pools.get_or_insert_with(|| Pools::new(PoolSettings::default()));
        Arc::clone(if pool == "cpu" { &pools.cpu } else { &pools.blocking })
    };
    let event_loop = py.import(intern!(py, "asyncio"))?.call_method0(intern!(py, "get_running_loop"))?;
    let future = event_loop.call_method0(intern!(py, "create_future"))?;
    let context = py.import(intern!(py, "contextvars"))?.call_method0(intern!(py, "copy_context"))?;
    let job = Job {
        function: function.unbind(),
        args: args.unbind(),
        named: named.map(Bound::unbind),
        context: context.unbind(),
        event_loop: event_loop.unbind(),
        future: future.clone().unbind(),
    };
    if let Err(job) = pool.give(job) {
        // Callers that have left still hold places.
        pool.sweep(py);
        if pool.give(job).is_err() {
            let error = py.import("vector2.errors")?.getattr("Unavailable")?;
            let text = format!("the threads of @on({}) are all busy, and enough calls wait for them", pool.name);
            return Err(PyErr::from_value(error.call1((text,))?));
        }
    }
    Ok(future)
}

pub(crate) const NO_LOOP: &str = "this code runs in a thread of @on(...), where nothing can be awaited: no database, no other \
     module and no other @on. Ask for the values first in the async def, and hand them over";

impl Pool {
    /// Gives the job back when the queue is full.
    fn give(self: &Arc<Self>, job: Job) -> Result<(), Job> {
        let mut state = lock(&self.state);
        // What runs counts too: of calls that come at once, no thread has taken one yet.
        if state.queue.len() + state.running >= self.size.saturating_mul(WAITING + 1) {
            return Err(job);
        }
        state.queue.push_back(job);
        if state.queue.len() > state.idle && state.threads < self.size {
            let pool = Arc::clone(self);
            let made = std::thread::Builder::new()
                .name(format!("vector2-{}", self.name))
                .spawn(move || pool.serve());
            match made {
                Ok(_) => state.threads += 1,
                // Without any thread nobody would ever take it.
                Err(_) if state.threads == 0 => {
                    if let Some(job) = state.queue.pop_back() {
                        return Err(job);
                    }
                }
                Err(_) => {}
            }
        }
        drop(state);
        self.news.notify_one();
        Ok(())
    }

    /// Drops the calls whose caller does not wait any more.
    fn sweep(&self, py: Python<'_>) {
        let held = std::mem::take(&mut lock(&self.state).queue);
        let mut waits: VecDeque<Job> = held.into_iter().filter(|job| !job.left(py)).collect();
        let mut state = lock(&self.state);
        waits.append(&mut state.queue);
        state.queue = waits;
        drop(state);
        self.news.notify_all();
    }

    /// The next job; `ran`: this thread comes from one. None: this thread ends, and is
    /// not counted any more.
    fn next(&self, ran: bool) -> Option<Job> {
        let mut state = lock(&self.state);
        state.running -= usize::from(ran);
        if let Some(job) = state.queue.pop_front() {
            state.running += 1;
            return Some(job);
        }
        state.idle += 1;
        let (mut state, _) = self
            .news
            .wait_timeout_while(state, IDLE, |state| state.queue.is_empty() && !state.closed)
            .unwrap_or_else(PoisonError::into_inner);
        state.idle -= 1;
        let job = state.queue.pop_front();
        match job {
            Some(_) => state.running += 1,
            None => state.threads -= 1,
        }
        job
    }

    /// One attach for the whole life of the thread: what a library keeps for each
    /// thread (`threading.local`) stays between two calls.
    fn serve(&self) {
        HERE.set(true);
        Python::try_attach(|py| {
            let mut ran = false;
            while let Some(job) = py.detach(|| self.next(ran)) {
                job.run(py);
                ran = true;
            }
        });
    }
}

impl Job {
    /// Nobody waits for the answer any more.
    fn left(&self, py: Python<'_>) -> bool {
        self.future.call_method0(py, intern!(py, "done")).is_ok_and(|done| done.is_truthy(py).unwrap_or(false))
    }

    fn run(self, py: Python<'_>) {
        if self.left(py) {
            return;
        }
        let (value, error) = match self.answer(py) {
            Ok(value) => (value.unbind(), py.None()),
            Err(error) => (py.None(), sendable(py, error).into_value(py).into_any()),
        };
        let told = settle_function(py).and_then(|settle| {
            let args = (settle, self.future.bind(py), value, error);
            self.event_loop.call_method1(py, intern!(py, "call_soon_threadsafe"), args)
        });
        // The loop is closed: the app has ended, and nobody waits.
        drop(told);
    }

    fn answer<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let mut args = vec![self.function.bind(py).clone()];
        args.extend(self.args.bind(py).iter());
        let named = self.named.as_ref().map(|named| named.bind(py));
        let run = self.context.bind(py).getattr(intern!(py, "run"))?;
        let value = run.call(PyTuple::new(py, args)?, named)?;
        // `return self.repo.one(id)`: nobody would ever run it.
        if value.hasattr(intern!(py, "__await__"))? {
            if let Some(close) = value.getattr_opt(intern!(py, "close"))? {
                close.call0()?;
            }
            return Err(PyRuntimeError::new_err(NO_LOOP));
        }
        Ok(value)
    }
}

/// A future refuses `StopIteration`.
fn sendable(py: Python<'_>, error: PyErr) -> PyErr {
    if !error.is_instance_of::<PyStopIteration>(py) {
        return error;
    }
    let made = PyRuntimeError::new_err("a function with @on(...) raised StopIteration");
    made.set_cause(py, Some(error));
    made
}

fn settle_function(py: Python<'_>) -> PyResult<Bound<'_, PyAny>> {
    static SETTLE: pyo3::sync::PyOnceLock<Py<PyAny>> = pyo3::sync::PyOnceLock::new();
    let made = SETTLE.get_or_try_init(py, || -> PyResult<_> { Ok(wrap_pyfunction!(settle, py)?.into_any().unbind()) })?;
    Ok(made.bind(py).clone())
}

/// On the asyncio thread: hands the answer to who waits, if somebody still does.
#[pyfunction]
fn settle(future: &Bound<'_, PyAny>, value: Bound<'_, PyAny>, error: Bound<'_, PyAny>) -> PyResult<()> {
    let py = future.py();
    if future.call_method0(intern!(py, "done"))?.is_truthy()? {
        return Ok(());
    }
    match error.is_none() {
        true => future.call_method1(intern!(py, "set_result"), (value,))?,
        false => future.call_method1(intern!(py, "set_exception"), (error,))?,
    };
    Ok(())
}
