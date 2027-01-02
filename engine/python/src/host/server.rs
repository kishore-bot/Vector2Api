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
use v2_runtime::{App as Routes, Jar};
use v2_server::Site;
use v2_security::Verified;
use v2_transport::Stats as Counters;

use super::out;
use super::stats::Stats;
use super::tag::{self, Of, Tag};
use super::once::Keeping;
use super::remote::Carry;
use super::hooked::Hooks;
use super::late::{LateSet, Reached};
use super::steps::Steps;
use super::make::{Made, Maker};
use super::net::{Net, Opened};
use super::catches::Catches;
use super::work::{Runnable, Running};
use super::watch::Watchdog;
use crate::bridge::encode::Encoder;
use crate::bridge::inbox::{Refusal, Answer, Inbox, Message};
use crate::bridge::pipe::Sink;
use crate::bridge::session::Session;
use crate::declare::Operation;
use crate::flows::{Events, States};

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
    /// A query whose providers may wait, which get a scope that cannot write.
    pub early: bool,
    /// The guards and arounds of the route.
    pub hooks: Option<Py<Hooks>>,
    /// The rule sets of `only` of its `allow=`; None in an app without such rules.
    pub sets: Option<Py<PyTuple>>,
    /// `once=True`: how long its keys stay, and the largest answer.
    pub once: Option<Keeping>,
    /// Set in a service of a split app.
    pub carry: Option<Arc<Carry>>,
    /// The method, bound to its unit.
    pub call: Py<PyAny>,
    /// The `@on_error` methods for this route. None: it has none.
    pub catches: Option<Catches>,
    /// The places in `Server::afters` of its `@on_success` methods.
    pub after: Box<[usize]>,
    /// The lazy objects that it reaches.
    pub late: Reached,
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
    /// `scoped` with the id and the time limit of a run of work.
    pub working: Py<PyAny>,
    pub pump: Py<PyAny>,
    /// Runs an `@on_error` method and gives its result to a `Caught`.
    pub caught: Py<PyAny>,
    /// Starts an `@on_success` method.
    pub after: Py<PyAny>,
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
            working: glue.getattr("working")?.unbind(),
            pump: glue.getattr("pump")?.unbind(),
            caught: glue.getattr("caught")?.unbind(),
            after: glue.getattr("after")?.unbind(),
            failed: glue.getattr("failed")?.unbind(),
        })
    }
}

/// Where the result of a handler goes.
pub(super) enum Output {
    Once(oneshot::Sender<Answer>),
    Stream(Py<Sink>),
}

/// Who asked, and how many module calls lead to it: kept for a follow-up.
pub(super) type By<'a> = (Option<&'a Verified>, u8);

/// A handler that is waiting for something.
pub(super) struct Waiting {
    pub task: Py<PyAny>,
    pub handler: usize,
    pub output: Output,
    /// The caller, for an `@on_error` or `@on_success` method.
    pub who: Option<Verified>,
    /// How many module calls lead to the request, which its follow-ups keep.
    pub depth: u8,
    /// The session that the handler holds, to wake what waits for it.
    pub session: Option<Py<Session>>,
    /// Its session cookies, which go out when it succeeds.
    pub jar: Option<Arc<Jar>>,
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

/// What the server needs for the runs of work of modules.
pub(super) struct WorkSetup {
    /// The place of a method is its number.
    pub works: Vec<Runnable>,
    /// The `@on_error` methods, run as work is.
    pub faults: Vec<Runnable>,
    /// The `@on_success` methods, run as work is.
    pub afters: Vec<Runnable>,
    /// A module in use wants the asker of a run.
    pub asks: bool,
    /// `[server] errors = "problem"`.
    pub problem: bool,
    /// `[limits] drain`: the time that running work gets at a stop.
    pub drain: Duration,
    /// `[limits] write_timeout`.
    pub patience: Duration,
    /// The routes of an app without a port. With a port the site keeps them; the
    /// engine services hold them weakly.
    pub routes: Option<Arc<Routes>>,
    /// The events of the app, when it injects `Send` or `Flow`.
    pub flows: Option<Arc<Events>>,
    /// The computations of `@state`.
    pub states: Option<Arc<States>>,
}

/// A running server. Comes from `App.serve`.
//
// Python may collect it on another thread. What it does on the loop still
// belongs to its owner, and any thread can drop the rest.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Server {
    owner: ThreadId,
    pub(super) inbox: Arc<Inbox>,
    pub(super) handlers: Vec<Handler>,
    pub(super) values: Arc<Made>,
    pub(super) event_loop: Loop,
    /// A call that waited longer than this is refused instead of started.
    pub(super) max_wait: Duration,
    /// `request_deadline`: the end of a request, for the calls of its modules.
    pub(super) deadline: Duration,
    /// `write_timeout`: how long `send` of a session waits, in seconds.
    pub(super) patience: f64,
    /// A step that holds up the loop for longer is reported. Zero is off.
    slow_step: Duration,
    pub(super) encoder: Arc<Encoder>,
    /// What `[answers]` says, for the answers that are not JSON.
    pub(super) rules: Arc<out::Rules>,
    /// The keys of the databases, for the stored answers of `once`.
    pub(super) keys: Arc<super::once_kept::Keys>,
    waiting: Mutex<AllWaiting>,
    pub(super) works: Vec<Runnable>,
    pub(super) faults: Vec<Runnable>,
    pub(super) afters: Vec<Runnable>,
    pub(super) asks_work: bool,
    pub(super) problem: bool,
    /// Set: each handler gets a scope with its tenant.
    pub(super) flows: Option<Arc<Events>>,
    states: Option<Arc<States>>,
    /// Set when the app has lazy objects that wait.
    pub(super) late: Option<Arc<LateSet>>,
    pub(super) drain: Duration,
    /// Kept only, for `engine.call` without a port.
    _routes: Option<Arc<Routes>>,
    running: Mutex<HashMap<u64, Running>>,
    host: String,
    /// Taken by `start`. None in an app that runs without a port.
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
        values: Made,
        event_loop: Loop,
        max_wait: Duration,
        deadline: Duration,
        host: String,
        site: Option<Site>,
        slow_step: Duration,
        net: Net,
        work: WorkSetup,
    ) -> Self {
        Self {
            owner: thread::current().id(),
            inbox,
            handlers,
            values: Arc::new(values),
            event_loop,
            max_wait,
            deadline,
            patience: work.patience.as_secs_f64(),
            slow_step,
            encoder: Arc::default(),
            rules: Arc::default(),
            keys: Arc::default(),
            waiting: Mutex::default(),
            works: work.works,
            faults: work.faults,
            afters: work.afters,
            asks_work: work.asks,
            problem: work.problem,
            flows: work.flows,
            states: work.states,
            late: None,
            drain: work.drain,
            _routes: work.routes,
            running: Mutex::default(),
            host,
            ready: Mutex::new(site),
            net: Mutex::new(Some(net)),
            watch: Mutex::default(),
            port: OnceLock::new(),
            last_stats: OnceLock::new(),
        }
    }

    /// The lazy objects of the app that has just started, when some wait.
    pub(super) fn with_late(&mut self, app: &Steps) {
        self.late = app.late.as_ref().map(|(late, _)| late.clone());
        if let Some(late) = &self.late {
            late.started(&self.values);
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

    pub(super) fn running(&self) -> MutexGuard<'_, HashMap<u64, Running>> {
        lock(&self.running)
    }

    /// Reads a number from the open port, when there is one.
    fn opened<T>(&self, read: impl FnOnce(&Opened) -> T) -> Option<T> {
        lock(&self.net).as_ref()?.open.as_ref().map(read)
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
        // Taken out, so no lock is held while the thread opens the port.
        let mut net = lock(&self.net).take().ok_or_else(again)?;
        let opened = py.detach(|| net.open(site));
        *lock(&self.net) = Some(net);
        let _ = self.port.set(opened?.port());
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
    pub(super) fn url(&self) -> String {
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
    pub(crate) fn drain(slf: &Bound<'_, Self>) -> PyResult<()> {
        let (py, this) = (slf.py(), slf.get());
        this.check_owner()?;
        let mut result = Ok(());
        for message in this.inbox.take(BATCH) {
            let outcome = match message {
                Message::Call(job) => Self::begin(slf, job),
                Message::Refused(refused) => {
                    let Refusal { handler, who, response, reply, request } = *refused;
                    let of = Of::Route(this.handlers[handler].operation.clone());
                    let _tagged = tag::enter(py, Tag::new(request, "request", of))?;
                    this.refused(py, handler, who.as_ref(), response, reply)
                }
                Message::Cancel(id) => this.cancel(py, id),
                Message::Room(id) => this.has_room(py, id),
                Message::Stopped(cut_off) => this.stopped(py, cut_off),
                Message::Work(job) => Self::begin_work(slf, job),
                Message::CancelWork(id) => this.cancel_work(py, id),
                Message::CancelAllWork => this.cancel_all_work(py),
            };
            // The rest of the batch comes first: every message is one request.
            result = result.and(outcome);
        }
        result
    }

    /// Finishes running requests and takes no new ones. A second call cuts off
    /// what is left. `keep_work`: the second call leaves running work alone, for
    /// the end of the app, which gives work its own time.
    #[pyo3(signature = (keep_work = false))]
    pub(crate) fn stop(&self, keep_work: bool) {
        // Dropped outside the lock of the inbox: each one answers its module.
        drop(self.inbox.close_work(!keep_work));
        // After the work is closed, so a module that wakes gets no new run.
        super::modules::stopping();
        // Readers get what they hold and the end, so live streams do not hold
        // up the drain.
        if let Some(events) = &self.flows {
            events.close();
        }
        // Ends the readers of each `@state`, which cancels its computation.
        if let Some(states) = &self.states {
            states.close();
        }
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
        // Before the modules close: every run that is left answers its module now.
        drop(self.inbox.close_work(false));
        let running = std::mem::take(&mut *self.running());
        drop(running);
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
        let mut tasks: Vec<_> = {
            let waiting = self.waiting();
            waiting.values().map(|one| one.task.clone_ref(py)).collect()
        };
        tasks.extend(self.running_tasks(py));
        tasks
    }

    /// The runs of work that have not finished yet.
    fn work_tasks(&self, py: Python<'_>) -> Vec<Py<PyAny>> {
        self.running_tasks(py)
    }

    /// The seconds that running work still has after a stop.
    fn work_left(&self) -> f64 {
        let since = self.inbox.work_closed().map_or(Duration::ZERO, |at| at.elapsed());
        self.drain.saturating_sub(since).as_secs_f64()
    }

    /// Requests that wait for Python.
    fn queue_depth(&self) -> usize {
        self.inbox.queue_depth()
    }

    /// The open HTTP/3 connections.
    fn open_connections(&self) -> usize {
        self.opened(|port| (port.open)()).unwrap_or(0)
    }

    fn stats(&self) -> Stats {
        let live = || self.opened(|port| (port.stats)());
        let found = self.last_stats.get().copied().or_else(live);
        Stats::from(found.unwrap_or_default())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The network thread never needs Python, so waiting for it here cannot
        // hang.
        drop(self.inbox.close_work(false));
        let running = std::mem::take(&mut *self.running());
        drop(running);
        if let Some(net) = lock(&self.net).take() {
            net.close();
        }
        // Dropping the watchdog tells its thread to stop. It does not wait.
        let _ = lock(&self.watch).take();
    }
}
