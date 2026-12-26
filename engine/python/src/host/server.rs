//! A running application, as the asyncio thread sees it.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, ThreadId};
use std::time::Duration;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use tokio::sync::oneshot;
use v2_server::Site;
use v2_transport::Stats as Counters;

use super::make::{Made, Maker};
use super::net::Net;
use super::watch::Watchdog;
use crate::bridge::encode::Encoder;
use crate::bridge::inbox::{Answer, Inbox, Message};
use crate::bridge::pipe::Sink;
use crate::declare::Operation;

/// Requests started in one turn of the asyncio loop.
const BATCH: usize = 32;

pub(super) struct Handler {
    pub operation: Arc<Operation>,
    /// What is made for each request.
    pub makers: Arc<[Maker]>,
    /// Its unit calls a module, so what modules put around a handler is entered.
    pub wraps: bool,
    /// The app keeps an asker for each request (a module has `caller = true`).
    pub asks: bool,
    /// It may call a contract, so the request keeps its tenant.
    pub calls: bool,
    /// The method, bound to its unit.
    pub call: Py<PyAny>,
}

/// What the engine needs of asyncio and of `vector2._loop`.
pub(super) struct Loop {
    pub event_loop: Py<PyAny>,
    /// A future with the number of requests that were cut off.
    pub stopped: Py<PyAny>,
    pub task_type: Py<PyAny>,
    /// `("loop", "eager_start")`
    pub task_options: Py<PyTuple>,
    pub cancelled: Py<PyAny>,
    /// The base class of errors that are meant for the client.
    pub public_error: Py<PyAny>,
    pub scoped: Py<PyAny>,
    pub pump: Py<PyAny>,
    /// Called as `failed(handler_name, exception)`.
    pub failed: Py<PyAny>,
}

impl Loop {
    pub fn new(event_loop: &Bound<'_, PyAny>, stopped: Py<PyAny>) -> PyResult<Self> {
        let py = event_loop.py();
        let asyncio = py.import("asyncio")?;
        let glue = py.import("vector2._loop")?;
        Ok(Self {
            event_loop: event_loop.clone().unbind(),
            stopped,
            task_type: asyncio.getattr("Task")?.unbind(),
            task_options: PyTuple::new(py, ["loop", "eager_start"])?.unbind(),
            cancelled: asyncio.getattr("CancelledError")?.unbind(),
            public_error: py
                .import("vector2.errors")?
                .getattr("VectorError")?
                .unbind(),
            scoped: glue.getattr("scoped")?.unbind(),
            pump: glue.getattr("pump")?.unbind(),
            failed: glue.getattr("failed")?.unbind(),
        })
    }
}

/// Where the result of a handler goes.
pub(super) enum Output {
    Once(oneshot::Sender<Answer>),
    Stream(Py<Sink>),
}

/// A handler that is waiting for something.
pub(super) struct Waiting {
    pub task: Py<PyAny>,
    pub handler: usize,
    pub output: Output,
}

/// Request numbers follow each other, so one multiplication spreads them.
#[derive(Default)]
pub(super) struct ById(u64);

impl Hasher for ById {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only numbers");
    }

    fn write_u64(&mut self, id: u64) {
        self.0 = id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type AllWaiting = HashMap<u64, Waiting, BuildHasherDefault<ById>>;

/// A running server. Comes from `App.serve`.
//
// Python may collect it on another thread. What it does on the loop still
// belongs to its owner, and any thread can drop the rest.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Server {
    owner: ThreadId,
    pub(super) inbox: Arc<Inbox>,
    pub(super) handlers: Vec<Handler>,
    pub(super) callers: Vec<Py<PyAny>>,
    pub(super) values: Arc<Made>,
    pub(super) event_loop: Loop,
    /// A call that waited longer than this is refused instead of started.
    pub(super) max_wait: Duration,
    /// `request_deadline`: the end of a request, for the calls of its modules.
    pub(super) deadline: Duration,
    /// A step that holds up the loop for longer is reported. Zero is off.
    slow_step: Duration,
    pub(super) encoder: Arc<Encoder>,
    waiting: Mutex<AllWaiting>,
    host: String,
    /// Taken by `start`.
    ready: Mutex<Option<Site>>,
    net: Mutex<Option<Net>>,
    /// Started with the server, ended by `close` or on drop.
    watch: Mutex<Option<Watchdog>>,
    port: OnceLock<u16>,
    last_stats: OnceLock<Counters>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    #[allow(clippy::too_many_arguments)] // Called once, from `App`.
    pub(super) fn new(
        inbox: Arc<Inbox>,
        handlers: Vec<Handler>,
        callers: Vec<Py<PyAny>>,
        values: Made,
        event_loop: Loop,
        max_wait: Duration,
        deadline: Duration,
        host: String,
        site: Site,
        slow_step: Duration,
    ) -> Self {
        Self {
            owner: thread::current().id(),
            inbox,
            handlers,
            callers,
            values: Arc::new(values),
            event_loop,
            max_wait,
            deadline,
            slow_step,
            encoder: Arc::default(),
            waiting: Mutex::default(),
            host,
            ready: Mutex::new(Some(site)),
            net: Mutex::default(),
            watch: Mutex::default(),
            port: OnceLock::new(),
            last_stats: OnceLock::new(),
        }
    }

    pub(super) fn check_owner(&self) -> PyResult<()> {
        if self.owner == thread::current().id() {
            return Ok(());
        }
        Err(PyRuntimeError::new_err(
            "the server must run on the thread that started it",
        ))
    }

    pub(super) fn waiting(&self) -> MutexGuard<'_, AllWaiting> {
        lock(&self.waiting)
    }

    fn stopped(&self, py: Python<'_>, cut_off: usize) -> PyResult<()> {
        let stopped = self.event_loop.stopped.bind(py);
        if !stopped.call_method0(intern!(py, "done"))?.is_truthy()? {
            stopped.call_method1(intern!(py, "set_result"), (cut_off,))?;
        }
        Ok(())
    }
}

#[pymethods]
impl Server {
    /// Opens the port.
    fn start(&self, py: Python<'_>) -> PyResult<()> {
        self.check_owner()?;
        let again = || PyRuntimeError::new_err("this server was started before");
        let site = lock(&self.ready).take().ok_or_else(again)?;
        let inbox = self.inbox.clone();
        let net = py.detach(move || Net::start(site, inbox))?;
        let _ = self.port.set(net.addr.port());
        *lock(&self.net) = Some(net);
        // The loop is the thread that runs now, so the watchdog asks this one.
        let watch = Watchdog::start(py, &self.event_loop.event_loop, self.slow_step)?;
        *lock(&self.watch) = watch;
        Ok(())
    }

    #[getter]
    fn host(&self) -> &str {
        &self.host
    }

    /// The port that is open. 0 before the start.
    #[getter]
    fn port(&self) -> u16 {
        self.port.get().copied().unwrap_or(0)
    }

    #[getter]
    fn url(&self) -> String {
        match self.host.contains(':') {
            true => format!("https://[{}]:{}", self.host, self.port()),
            false => format!("https://{}:{}", self.host, self.port()),
        }
    }

    /// The file descriptor that becomes readable when `drain` has work.
    fn fileno(&self) -> i32 {
        self.inbox.fd()
    }

    /// Runs what has arrived. Called by the asyncio loop.
    fn drain(slf: &Bound<'_, Self>) -> PyResult<()> {
        let (py, this) = (slf.py(), slf.get());
        this.check_owner()?;
        let mut result = Ok(());
        for message in this.inbox.take(BATCH) {
            let outcome = match message {
                Message::Call(job) => Self::begin(slf, job),
                Message::Cancel(id) => this.cancel(py, id),
                Message::Room(id) => this.has_room(py, id),
                Message::Stopped(cut_off) => this.stopped(py, cut_off),
            };
            // The rest of the batch comes first: every message is one request.
            result = result.and(outcome);
        }
        result
    }

    /// Finishes running requests and takes no new ones. A second call cuts off
    /// what is left.
    pub(crate) fn stop(&self) {
        if let Some(net) = &*lock(&self.net) {
            net.stop();
        }
    }

    /// Waits for the end. Gives how many requests were cut off.
    fn finished<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        py.import(intern!(py, "asyncio"))?
            .call_method1(intern!(py, "shield"), (&self.event_loop.stopped,))
    }

    /// Ends the network thread.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        self.check_owner()?;
        // Taken first, because Python can run while the thread ends.
        let net = lock(&self.net).take();
        if let Some(net) = net {
            let _ = self.last_stats.set(py.detach(|| net.close()));
        }
        // Taken out first. Waiting for the thread needs the GIL to be free.
        let watch = lock(&self.watch).take();
        if let Some(watch) = watch {
            py.detach(|| watch.end());
        }
        lock(&self.ready).take();
        self.stopped(py, 0)
    }

    /// The handlers that have not finished yet.
    fn tasks(&self, py: Python<'_>) -> Vec<Py<PyAny>> {
        let waiting = self.waiting();
        waiting.values().map(|one| one.task.clone_ref(py)).collect()
    }

    /// Requests that wait for Python.
    fn queue_depth(&self) -> usize {
        self.inbox.queue_depth()
    }

    /// The open HTTP/3 connections.
    fn open_connections(&self) -> usize {
        lock(&self.net).as_ref().map_or(0, |net| (net.open)())
    }

    fn stats(&self) -> Stats {
        let live = || lock(&self.net).as_ref().map(|net| (net.stats)());
        let found = self.last_stats.get().copied().or_else(live);
        Stats::from(found.unwrap_or_default())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The network thread never needs Python, so waiting for it here cannot
        // hang.
        if let Some(net) = lock(&self.net).take() {
            net.close();
        }
        // Dropping the watchdog tells its thread to stop. It does not wait.
        let _ = lock(&self.watch).take();
    }
}

/// What a server has done so far.
#[pyclass(frozen, get_all, module = "vector2")]
pub(crate) struct Stats {
    in_flight: usize,
    served: u64,
    shed: u64,
    cancelled: u64,
    refused_connections: u64,
}

impl From<Counters> for Stats {
    fn from(from: Counters) -> Self {
        Self {
            in_flight: from.in_flight,
            served: from.served,
            shed: from.shed,
            cancelled: from.cancelled,
            refused_connections: from.refused_connections,
        }
    }
}

#[pymethods]
impl Stats {
    fn __repr__(&self) -> String {
        format!(
            "Stats(in_flight={}, served={}, shed={}, cancelled={}, refused_connections={})",
            self.in_flight, self.served, self.shed, self.cancelled, self.refused_connections
        )
    }
}
