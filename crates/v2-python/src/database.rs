//! Database calls from Python handlers.
//!
//! The pool lives on a thread of its own, which never takes the GIL. Python
//! hands over a statement with an asyncio future. The answer comes back through
//! a queue and an eventfd that the asyncio loop watches, and only then rows
//! become Python objects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::wake::Wake;
use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use v2_core::{Type, Value, parse_json};
use v2_db::{Begin, Error, Isolation, Kind, Lease, Param, Pool, Rows, Savepoint, Settings, Tls};

use crate::encode::Encoder;
use crate::schema::{Builder, compile};

/// How long `close` waits for queries that still run.
const CLOSE: Duration = Duration::from_secs(2);
/// How often unused connections are looked for.
const SWEEP: Duration = Duration::from_secs(60);
const MAX_REPLICAS: usize = 32;

thread_local! {
    static ENCODER: Encoder = Encoder::default();
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `vector2.config.settings.DatabaseSettings`, with the password as text.
#[derive(FromPyObject)]
struct SettingsSpec {
    #[pyo3(item, default)]
    read_only: bool,
    #[pyo3(item)]
    host: String,
    #[pyo3(item)]
    port: u16,
    #[pyo3(item)]
    name: String,
    #[pyo3(item)]
    user: String,
    #[pyo3(item)]
    password: Option<String>,
    #[pyo3(item)]
    tls: bool,
    #[pyo3(item)]
    ca: Option<PathBuf>,
    #[pyo3(item)]
    pool: u32,
    #[pyo3(item)]
    wait: f64,
    #[pyo3(item)]
    statement_timeout: f64,
}

impl SettingsSpec {
    fn build(self) -> PyResult<Settings> {
        let seconds = |value: f64| {
            Duration::try_from_secs_f64(value).map_err(|e| PyValueError::new_err(e.to_string()))
        };
        Ok(Settings {
            host: self.host,
            port: self.port,
            database: self.name,
            user: self.user,
            password: self.password,
            tls: match self.ca {
                _ if !self.tls => Tls::Off,
                Some(path) => Tls::Ca(path),
                None => Tls::Auto,
            },
            size: self.pool,
            wait: seconds(self.wait)?,
            statement: seconds(self.statement_timeout)?,
        })
    }
}

/// Answers on their way to the asyncio thread.
struct Done {
    queue: Mutex<Vec<(u64, Result<Rows, Error>)>>,
    event: Wake,
}

impl Done {
    fn push(&self, id: u64, answer: Result<Rows, Error>) {
        let mut queue = lock(&self.queue);
        queue.push((id, answer));
        if queue.len() == 1 {
            // Publish the event and the answer under the same lock. Otherwise a
            // drain can take this answer before its notification gets signaled.
            self.event.signal();
        }
    }

    fn take(&self) -> Vec<(u64, Result<Rows, Error>)> {
        let mut queue = lock(&self.queue);
        self.event.clear();
        std::mem::take(&mut *queue)
    }
}

/// A statement that has no answer yet.
struct Call {
    future: Py<PyAny>,
    reader: Option<Py<Reader>>,
    task: AbortHandle,
}

struct Thread {
    handle: JoinHandle<()>,
    stop: oneshot::Sender<()>,
}

/// Open transactions by number. Each holds one connection. Statements of one
/// transaction take turns, even when several tasks of a request send them.
type Transactions = Arc<Mutex<HashMap<u64, Arc<tokio::sync::Mutex<Lease>>>>>;

/// The transaction of a statement, or `Ended` when it is over.
fn transaction(open: &Transactions, id: u64) -> Result<Arc<tokio::sync::Mutex<Lease>>, Error> {
    lock(open).get(&id).cloned().ok_or(Error::Ended)
}

/// Only a pool and its runtime cross threads. No Python references in the page path.
#[derive(Default)]
pub(crate) struct Replicas {
    healthy: Mutex<Vec<(Pool, Handle)>>,
    next: AtomicU64,
}

impl Replicas {
    pub(crate) fn pick(&self) -> Option<(Pool, Handle)> {
        let healthy = lock(&self.healthy);
        if healthy.is_empty() {
            return None;
        }
        let turn = self.next.fetch_add(1, Ordering::Relaxed);
        Some(healthy[(turn % healthy.len() as u64) as usize].clone())
    }
}

#[pyclass(frozen, module = "vector2._native")]
pub(crate) struct Database {
    pub(crate) pool: Pool,
    pub(crate) runtime: Handle,
    pub(crate) replicas: Arc<Replicas>,
    read_only: bool,
    thread: Mutex<Option<Thread>>,
    done: Arc<Done>,
    waiting: Mutex<HashMap<u64, Call>>,
    transactions: Transactions,
    next_id: AtomicU64,
    /// Makes an exception from `(kind, code, message, constraint)`.
    failure: Py<PyAny>,
    /// By name, what makes an object from text, such as `date.fromisoformat`.
    makers: Py<PyDict>,
}

#[pymethods]
impl Database {
    #[new]
    fn new(
        py: Python<'_>,
        settings: SettingsSpec,
        failure: Py<PyAny>,
        makers: Py<PyDict>,
    ) -> PyResult<Self> {
        let read_only = settings.read_only;
        let settings = settings.build()?;
        let pool = if read_only {
            Pool::read_only(&settings)
        } else {
            Pool::new(&settings)
        }
        .map_err(|e| to_python(py, &failure, &e))?;
        let (stop, stopped) = oneshot::channel();
        let (started, start) = mpsc::channel();
        let of_thread = pool.clone();
        let handle = std::thread::Builder::new()
            .name("vector2-db".into())
            .spawn(move || run(&of_thread, stopped, &started))?;
        let runtime = start
            .recv()
            .map_err(|_| PyRuntimeError::new_err("the database thread died"))??;
        Ok(Self {
            pool,
            runtime,
            replicas: Arc::default(),
            read_only,
            thread: Mutex::new(Some(Thread { handle, stop })),
            done: Arc::new(Done {
                queue: Mutex::default(),
                event: Wake::new()?,
            }),
            waiting: Mutex::default(),
            transactions: Arc::default(),
            next_id: AtomicU64::new(0),
            failure,
            makers,
        })
    }

    /// Replace the healthy read-only pools visible to running native page routes.
    fn set_replicas(&self, databases: &Bound<'_, PyList>) -> PyResult<()> {
        if self.read_only || databases.len() > MAX_REPLICAS {
            return Err(PyValueError::new_err(
                "expected a primary and at most 32 replicas",
            ));
        }
        let mut healthy = Vec::with_capacity(databases.len());
        for item in databases.iter() {
            let replica = item.extract::<PyRef<'_, Database>>()?;
            if !replica.read_only {
                return Err(PyValueError::new_err("replica sessions must be read-only"));
            }
            healthy.push((replica.pool.clone(), replica.runtime.clone()));
        }
        *lock(&self.replicas.healthy) = healthy;
        Ok(())
    }

    /// Pool pressure and lease ages, including native pages.
    fn pool_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let stats = self.pool.stats();
        let result = PyDict::new(py);
        result.set_item("capacity", stats.capacity)?;
        result.set_item("in_use", stats.in_use)?;
        result.set_item("idle", stats.idle)?;
        result.set_item("waiting", stats.waiting)?;
        result.set_item("timeouts", stats.timeouts)?;
        result.set_item("oldest_ms", stats.oldest_ms)?;
        Ok(result)
    }

    /// File descriptor that becomes readable when `drain` has work.
    fn fileno(&self) -> i32 {
        self.done.event.fd()
    }

    /// Starts a statement. `future` gets `(rows, changed)`. Without a reader
    /// every row is a dict. `by_hand` is for SQL that the engine did not write.
    /// With `tx` it runs in that open transaction.
    #[pyo3(signature = (sql, values, by_hand, future, reader, tx=None, column_checks=None))]
    #[allow(clippy::too_many_arguments)] // follows the Python database interface
    fn run(
        &self,
        sql: String,
        values: Vec<Bound<'_, PyAny>>,
        by_hand: bool,
        future: Py<PyAny>,
        reader: Option<Py<Reader>>,
        tx: Option<u64>,
        column_checks: Option<Vec<String>>,
    ) -> PyResult<u64> {
        if column_checks.is_some() && (tx.is_none() || !by_hand) {
            return Err(PyValueError::new_err(
                "column checks require handwritten SQL in a transaction",
            ));
        }
        let params = values.iter().map(param).collect::<PyResult<Vec<_>>>()?;
        let (pool, open) = (self.pool.clone(), self.transactions.clone());
        self.start(future, reader, move |_| async move {
            match (tx, by_hand) {
                (None, false) => pool.query(&sql, &params).await,
                (None, true) => pool.sql(&sql, &params).await,
                (Some(tx), _) => {
                    let lease = transaction(&open, tx)?;
                    let mut lease = lease.lock().await;
                    if by_hand {
                        if let Some(checks) = column_checks.as_deref() {
                            lease.resolve_columns(checks).await?;
                        }
                        lease.sql(&sql, &params).await
                    } else {
                        lease.query(&sql, &params).await
                    }
                }
            }
        })
    }

    /// Takes a connection and starts a transaction on it. The number that
    /// comes back names the transaction, and is the ticket for `cancel` too.
    /// `future` gets `([], 0)` when it has started.
    fn begin(
        &self,
        isolation: &str,
        read_only: bool,
        limit: f64,
        future: Py<PyAny>,
    ) -> PyResult<u64> {
        let how = begin_of(isolation, read_only, limit)?;
        let (pool, open) = (self.pool.clone(), self.transactions.clone());
        self.start(future, None, move |id| async move {
            let mut lease = pool.lease().await?;
            lease.begin(how).await?;
            lock(&open).insert(id, Arc::new(tokio::sync::Mutex::new(lease)));
            Ok(Rows::empty())
        })
    }

    /// `begin` together with the first statement, a SELECT that the engine
    /// wrote, in one round trip. Gives the number of the transaction and the
    /// ticket of the statement. Both futures get their answer at the same time.
    #[allow(clippy::too_many_arguments)] // follows the Python database interface
    fn begin_and_read(
        &self,
        isolation: &str,
        read_only: bool,
        limit: f64,
        begun: Py<PyAny>,
        sql: String,
        values: Vec<Bound<'_, PyAny>>,
        future: Py<PyAny>,
        reader: Option<Py<Reader>>,
    ) -> PyResult<(u64, u64)> {
        let how = begin_of(isolation, read_only, limit)?;
        let params = values.iter().map(param).collect::<PyResult<Vec<_>>>()?;
        if lock(&self.thread).is_none() {
            return Err(PyRuntimeError::new_err("the database is closed"));
        }
        let tx = self.next_id.fetch_add(2, Ordering::Relaxed);
        let statement = tx + 1;
        let (pool, open) = (self.pool.clone(), self.transactions.clone());
        let done = self.done.clone();
        let task = self.runtime.spawn(async move {
            let (started, answer) = match pool.lease().await {
                Err(error) => (Err(error.clone()), Err(error)),
                Ok(mut lease) => {
                    let (started, answer) = lease.begin_and_read(how, &sql, &params).await;
                    if started.is_ok() {
                        lock(&open).insert(tx, Arc::new(tokio::sync::Mutex::new(lease)));
                    }
                    (started, answer)
                }
            };
            done.push(tx, started.map(|()| Rows::empty()));
            done.push(statement, answer);
        });
        let mut waiting = lock(&self.waiting);
        for (id, future, reader) in [(tx, begun, None), (statement, future, reader)] {
            let task = task.abort_handle();
            waiting.insert(
                id,
                Call {
                    future,
                    reader,
                    task,
                },
            );
        }
        Ok((tx, statement))
    }

    /// Commits or rolls back, and gives the connection back. After this every
    /// statement of the transaction fails with "the transaction has ended".
    fn finish(&self, tx: u64, commit: bool, future: Py<PyAny>) -> PyResult<u64> {
        let open = self.transactions.clone();
        self.start(future, None, move |_| async move {
            let lease = lock(&open).remove(&tx).ok_or(Error::Ended)?;
            // Waits for statements that are still running.
            let mut lease = lease.lock().await;
            if commit {
                lease.commit().await?;
            } else {
                lease.rollback().await?;
            }
            Ok(Rows::empty())
        })
    }

    /// `step` is make, release or rollback. The engine makes the name.
    fn savepoint(&self, tx: u64, number: u32, step: &str, future: Py<PyAny>) -> PyResult<u64> {
        let step = match step {
            "make" => Savepoint::Make,
            "release" => Savepoint::Release,
            "rollback" => Savepoint::RollBack,
            other => {
                return Err(PyValueError::new_err(format!(
                    "no savepoint step {other:?}"
                )));
            }
        };
        let open = self.transactions.clone();
        self.start(future, None, move |_| async move {
            let lease = transaction(&open, tx)?;
            lease.lock().await.savepoint(number, step).await?;
            Ok(Rows::empty())
        })
    }

    /// Gives up a statement. The server is told to stop it.
    fn cancel(&self, id: u64) {
        let call = lock(&self.waiting).remove(&id);
        if let Some(call) = call {
            // The query is dropped on its own thread, where it can still send
            // the cancel request.
            call.task.abort();
        }
    }

    /// Hands out the answers that have arrived. Called by the asyncio loop.
    fn drain(&self, py: Python<'_>) -> PyResult<()> {
        for (id, answer) in self.done.take() {
            let Some(call) = lock(&self.waiting).remove(&id) else {
                continue; // given up
            };
            let future = call.future.bind(py);
            if future.call_method0(intern!(py, "done"))?.is_truthy()? {
                continue;
            }
            match self.answer(py, call.reader, answer) {
                Ok(value) => future.call_method1(intern!(py, "set_result"), (value,))?,
                Err(e) => future.call_method1(intern!(py, "set_exception"), (e,))?,
            };
        }
        Ok(())
    }

    /// Waits a moment for what still runs, then closes every connection.
    fn close(&self, py: Python<'_>) {
        let thread = lock(&self.thread).take();
        if let Some(Thread { handle, stop }) = thread {
            for (_, call) in lock(&self.waiting).drain() {
                call.task.abort();
            }
            // Their connections close, and the server rolls them back.
            lock(&self.transactions).clear();
            let _ = stop.send(());
            py.detach(|| {
                let _ = handle.join();
            });
        }
    }
}

impl Database {
    /// Runs `work` on the database thread. Its answer goes to `future`.
    fn start<F>(
        &self,
        future: Py<PyAny>,
        reader: Option<Py<Reader>>,
        work: impl FnOnce(u64) -> F,
    ) -> PyResult<u64>
    where
        F: Future<Output = Result<Rows, Error>> + Send + 'static,
    {
        if lock(&self.thread).is_none() {
            return Err(PyRuntimeError::new_err("the database is closed"));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (done, work) = (self.done.clone(), work(id));
        // The answer cannot be missed: `drain` runs on this thread too.
        let task = self.runtime.spawn(async move {
            done.push(id, work.await);
        });
        let call = Call {
            future,
            reader,
            task: task.abort_handle(),
        };
        lock(&self.waiting).insert(id, call);
        Ok(id)
    }

    fn answer(
        &self,
        py: Python<'_>,
        reader: Option<Py<Reader>>,
        answer: Result<Rows, Error>,
    ) -> PyResult<(Py<PyList>, u64)> {
        let failed = |e: Error| to_python(py, &self.failure, &e);
        let rows = answer.map_err(failed)?;
        let list = match reader {
            Some(reader) => reader.get().read(py, &rows, failed)?,
            None => self.dicts(py, &rows, failed)?,
        };
        Ok((list.unbind(), rows.changed()))
    }

    fn dicts<'py>(
        &self,
        py: Python<'py>,
        rows: &Rows,
        failed: impl Fn(Error) -> PyErr,
    ) -> PyResult<Bound<'py, PyList>> {
        let makers = self.makers.bind(py);
        let columns = rows
            .columns()
            .map(|(name, kind)| {
                let maker = match kind {
                    Kind::Plain => None,
                    Kind::Date => Some("date"),
                    Kind::DateTime => Some("datetime"),
                    Kind::Uuid => Some("uuid"),
                    Kind::Decimal => Some("decimal"),
                    Kind::Json => Some("json"),
                };
                let builder = match maker {
                    None => Builder::Plain,
                    Some(maker) => {
                        let found = makers.get_item(maker)?;
                        let found = found.ok_or_else(|| PyValueError::new_err(maker))?;
                        Builder::FromText(found.unbind())
                    }
                };
                Ok((PyString::new(py, name), builder))
            })
            .collect::<PyResult<Vec<_>>>()?;
        let list = PyList::empty(py);
        for row in 0..rows.len() {
            let dict = PyDict::new(py);
            for (column, (name, builder)) in columns.iter().enumerate() {
                let value = rows.get(row, column).map_err(&failed)?;
                if dict.contains(name)? {
                    return Err(failed(Error::Column {
                        name: name.to_string(),
                        message: "is there twice. Give one of them another name with AS".into(),
                    }));
                }
                dict.set_item(name, builder.value(py, &value)?)?;
            }
            list.append(dict)?;
        }
        Ok(list)
    }
}

fn begin_of(isolation: &str, read_only: bool, limit: f64) -> PyResult<Begin> {
    let isolation = match isolation {
        "read committed" => Isolation::ReadCommitted,
        "repeatable read" => Isolation::RepeatableRead,
        "serializable" => Isolation::Serializable,
        other => {
            return Err(PyValueError::new_err(format!(
                "no isolation level {other:?}"
            )));
        }
    };
    if !(limit.is_finite() && limit > 0.0) {
        return Err(PyValueError::new_err(
            "the limit of a transaction must be above 0",
        ));
    }
    Ok(Begin {
        isolation,
        read_only,
        limit: Duration::from_secs_f64(limit),
    })
}

/// The database thread. Nothing here runs at the same time as anything else.
fn run(
    pool: &Pool,
    mut stopped: oneshot::Receiver<()>,
    started: &mpsc::Sender<std::io::Result<Handle>>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = started.send(Err(e));
            return;
        }
    };
    let _ = started.send(Ok(runtime.handle().clone()));
    runtime.block_on(async {
        while tokio::time::timeout(SWEEP, &mut stopped).await.is_err() {
            pool.close_unused();
        }
        pool.close(CLOSE).await;
        // The connections say goodbye to the server.
        tokio::task::yield_now().await;
    });
    runtime.shutdown_timeout(CLOSE);
}

fn to_python(py: Python<'_>, failure: &Py<PyAny>, error: &Error) -> PyErr {
    let message = error.to_string();
    let (kind, code, constraint) = match error {
        Error::PoolTimeout => ("pool_timeout", None, None),
        Error::Connect(_) => ("connect", None, None),
        Error::Lost => ("lost", None, None),
        Error::Timeout => ("timeout", None, None),
        Error::Refused {
            code, constraint, ..
        } => ("refused", Some(code), constraint.as_ref()),
        // The client sent text PostgreSQL cannot store: a 400, with the words of a
        // Rust route. The cause names the parameter, for the developer only.
        Error::Unstorable { .. } => {
            let invalid = py
                .import("vector2.core.errors")
                .and_then(|module| module.getattr("Invalid"))
                .and_then(|class| class.call1(("the request is not valid",)))
                .map_or_else(|e| e, PyErr::from_value);
            invalid.set_cause(py, Some(PyValueError::new_err(message)));
            return invalid;
        }
        Error::Param { .. } | Error::Statement | Error::Column { .. } => ("wrong", None, None),
        Error::Ended => ("ended", None, None),
    };
    match failure.bind(py).call1((kind, code, message, constraint)) {
        Ok(made) => PyErr::from_value(made),
        Err(e) => e,
    }
}

/// A Python value for a statement.
pub(crate) fn param(value: &Bound<'_, PyAny>) -> PyResult<Param> {
    if let Ok(list) = value.cast_exact::<PyList>() {
        return list
            .iter()
            .map(|v| single(&v))
            .collect::<PyResult<_>>()
            .map(Param::List);
    }
    if let Ok(tuple) = value.cast_exact::<PyTuple>() {
        return tuple
            .iter()
            .map(|v| single(&v))
            .collect::<PyResult<_>>()
            .map(Param::List);
    }
    single(value).map(Param::One)
}

fn single(value: &Bound<'_, PyAny>) -> PyResult<Value> {
    if let Ok(text) = value.cast_exact::<PyString>() {
        Ok(Value::Text(text.to_str()?.into()))
    } else if value.is_none() {
        Ok(Value::Null)
    } else if let Ok(flag) = value.cast_exact::<PyBool>() {
        Ok(Value::Bool(flag.is_true()))
    } else if let Ok(number) = value.cast_exact::<PyInt>() {
        number.extract().map(Value::Int).map_err(|_| {
            PyValueError::new_err("an int for the database has at most 64 bits. Use a Decimal")
        })
    } else if let Ok(number) = value.cast_exact::<PyFloat>() {
        if !number.value().is_finite() {
            return Err(PyValueError::new_err(
                "the database takes no NaN or infinity",
            ));
        }
        Ok(Value::Float(number.value()))
    } else {
        match ENCODER.with(|encoder| encoder.simple(value))? {
            Some(simple) => single(&simple),
            None => Err(PyTypeError::new_err(format!(
                "a {} is not a single value, so it cannot go into a statement",
                value.get_type().qualname()?
            ))),
        }
    }
}

/// Makes objects of one class from rows.
#[pyclass(frozen, module = "vector2._native")]
pub(crate) struct Reader {
    class: Py<PyType>,
    fields: Vec<Place>,
    /// The columns are those of the model, in its order. Objects are made
    /// without calling the class. Otherwise columns are found by name.
    is_model: bool,
}

struct Place {
    name: Py<PyString>,
    ty: Type,
    builder: Builder,
    required: bool,
}

#[pymethods]
impl Reader {
    /// `fields` are `vector2.core.types.FieldShape`.
    #[new]
    fn new(class: Py<PyType>, fields: Vec<Bound<'_, PyAny>>, is_model: bool) -> PyResult<Self> {
        let fields = fields
            .iter()
            .map(|field| {
                let (ty, builder) = compile(&field.getattr("shape")?)?;
                Ok(Place {
                    name: field.getattr("name")?.cast_into::<PyString>()?.unbind(),
                    ty,
                    builder,
                    required: field.getattr("required")?.extract()?,
                })
            })
            .collect::<PyResult<_>>()?;
        Ok(Self {
            class,
            fields,
            is_model,
        })
    }

    /// The value of one field as JSON text. It must fit the type, or else
    /// nobody could read it again.
    fn to_json(&self, py: Python<'_>, field: usize, value: &Bound<'_, PyAny>) -> PyResult<String> {
        let place = &self.fields[field];
        let json = ENCODER.with(|encoder| encoder.encode(value))?;
        if let Err(problems) = parse_json(&place.ty, &json) {
            let problem = &problems[0];
            let name = place.name.bind(py);
            let dot = if problem.field.is_empty() || problem.field.starts_with('[') {
                ""
            } else {
                "."
            };
            return Err(PyValueError::new_err(format!(
                "{name}{dot}{}: {}",
                problem.field, problem.message
            )));
        }
        String::from_utf8(json).map_err(|e| PyValueError::new_err(e.to_string()))
    }
}

impl Reader {
    fn read<'py>(
        &self,
        py: Python<'py>,
        rows: &Rows,
        failed: impl Fn(Error) -> PyErr,
    ) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        if rows.is_empty() {
            return Ok(list);
        }
        let places = self.places(py, rows).map_err(&failed)?;
        let class = self.class.bind(py);
        for row in 0..rows.len() {
            let made = if self.is_model {
                Some(class.call_method1(intern!(py, "__new__"), (class,))?)
            } else {
                None
            };
            let values = match &made {
                // A model is frozen, but its dict is not.
                Some(made) => made
                    .getattr(intern!(py, "__dict__"))?
                    .cast_into::<PyDict>()?,
                None => PyDict::new(py),
            };
            for (column, place) in places.iter().enumerate() {
                if let Some(children) = rows.children(row, column, &place.ty).map_err(&failed)? {
                    values.set_item(&place.name, place.builder.data(py, &children)?)?;
                    continue;
                }
                let value = rows.get(row, column).map_err(&failed)?;
                let built = place.build(py, &value).map_err(|problem| match problem {
                    Problem::Python(e) => e,
                    Problem::Text(message) => failed(Error::Column {
                        name: place.name.to_string(),
                        message,
                    }),
                })?;
                values.set_item(&place.name, built)?;
            }
            list.append(match made {
                Some(made) => made,
                None => class.call((), Some(&values))?,
            })?;
        }
        Ok(list)
    }

    /// The field for each column.
    fn places(&self, py: Python<'_>, rows: &Rows) -> Result<Vec<&Place>, Error> {
        if self.is_model {
            return Ok(self.fields.iter().collect());
        }
        let problem = |name: &str, message: &str| Error::Column {
            name: name.into(),
            message: message.into(),
        };
        let mut left: HashMap<String, &Place> = self
            .fields
            .iter()
            .map(|place| (place.name.bind(py).to_string(), place))
            .collect();
        let mut places = Vec::new();
        for (name, _) in rows.columns() {
            let message = "the class has no such field, or the column is there twice";
            places.push(left.remove(name).ok_or_else(|| problem(name, message))?);
        }
        match left.iter().find(|(_, place)| place.required) {
            Some((name, _)) => Err(problem(name, "the class needs it, but it was not selected")),
            None => Ok(places),
        }
    }
}

enum Problem {
    Text(String),
    Python(PyErr),
}

impl Place {
    fn build<'py>(&self, py: Python<'py>, value: &Value) -> Result<Bound<'py, PyAny>, Problem> {
        let (ty, nullable) = match &self.ty {
            Type::Nullable(inner) => (&**inner, true),
            ty => (ty, false),
        };
        let wrong = |what: &str| Err(Problem::Text(what.into()));
        match (ty, value) {
            (_, Value::Null) if nullable => {}
            (_, Value::Null) => return wrong("is NULL, but the field has no `| None`"),
            (Type::List { .. } | Type::Object(_), Value::Text(json)) => {
                let data = parse_json(ty, json.as_bytes())
                    .map_err(|_| Problem::Text("the JSON does not fit the type".into()))?;
                return self.builder.data(py, &data).map_err(Problem::Python);
            }
            (Type::Float { .. }, Value::Float(_) | Value::Int(_))
            | (Type::Bool, Value::Bool(_))
            | (Type::Int { .. }, Value::Int(_))
            | (Type::Choice(_), Value::Int(_) | Value::Text(_))
            | (
                Type::Text { .. } | Type::Date | Type::DateTime | Type::Uuid | Type::Decimal,
                Value::Text(_),
            ) => {}
            (Type::Decimal, Value::Int(n)) => {
                let text = Value::Text(n.to_string().into());
                return self.builder.value(py, &text).map_err(Problem::Python);
            }
            _ => return wrong("has another type than the field. Use a cast in the SQL"),
        }
        let value = match (ty, value) {
            #[allow(clippy::cast_precision_loss)] // as Python does it
            (Type::Float { .. }, Value::Int(n)) => &Value::Float(*n as f64),
            _ => value,
        };
        self.builder.value(py, value).map_err(Problem::Python)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod done_tests {
    use std::sync::Arc;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::{Done, Rows, Wake};

    #[test]
    fn completion_readiness_tracks_queue_during_concurrent_pushes() {
        const ANSWERS: u64 = 8192;
        let done = Arc::new(Done {
            queue: Default::default(),
            event: Wake::new().unwrap(),
        });
        std::thread::scope(|scope| {
            let producer = Arc::clone(&done);
            scope.spawn(move || {
                for id in 0..ANSWERS {
                    producer.push(id, Ok(Rows::empty()));
                }
            });
            let mut received = 0;
            while received < ANSWERS {
                let mut fds = [PollFd::new(&done.event, PollFlags::IN)];
                let timeout = Timespec {
                    tv_sec: 5,
                    tv_nsec: 0,
                };
                assert_eq!(poll(&mut fds, Some(&timeout)).unwrap(), 1);
                let answers = done.take();
                assert!(!answers.is_empty(), "notification without an answer");
                for (id, answer) in answers {
                    assert_eq!(id, received);
                    assert!(answer.unwrap().is_empty());
                    received += 1;
                }
            }
        });
        let mut fds = [PollFd::new(&done.event, PollFlags::IN)];
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        assert_eq!(poll(&mut fds, Some(&now)).unwrap(), 0);
    }
}
