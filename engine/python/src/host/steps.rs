//! The values of one request, made one after the other, and its handler.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyList, PyTuple, PyType};
use v2_inject::From;
use v2_core::pulse::Trace;
use v2_security::Verified;

use super::asker::Asker;
use super::once::{Claim, Stored, kept};
use super::once_kept;
use super::out;
use super::hooked::Hooks;
use super::make::{Made, Maker, Parts};
use super::remote::Carry;
use crate::bridge::encode::Encoder;
use crate::bridge::invoke;
use crate::declare::{How, Operation, Source, WorkArg, WorkMethod};
use crate::flows::Scope;

/// What runs once the values are made.
enum Runs {
    /// The handler of a route, and its method bound to its unit. What a step of the
    /// request makes is still None in `args`.
    Route(Arc<Operation>, Py<PyAny>, Vec<Py<PyAny>>),
    /// A method that a module runs, with the values of its input. None: left out.
    Work(Arc<WorkMethod>, Vec<Option<Py<PyAny>>>),
}

/// The handler that runs once the values of its request are made.
struct Target {
    runs: Runs,
    wraps: bool,
    /// It may call a contract, which needs the tenant of the request.
    calls: bool,
    /// A module in use wants the asker of this request.
    asks: bool,
    /// A query whose providers may wait: the scope of the modules is entered
    /// before they are made, so they can write nothing.
    early: bool,
    /// The guards and arounds of the route.
    hooks: Option<Py<Hooks>>,
}

/// What `vector2._loop` does around the handler of one route.
pub(crate) struct Scopes {
    /// The scope of the modules is entered around the handler.
    pub wraps: bool,
    /// A module in use wants the asker.
    pub asks: bool,
    /// The request keeps its tenant for the contracts that it calls.
    pub calls: bool,
    pub early: bool,
    pub hooks: Option<Py<Hooks>>,
}

/// The claim of a `once=True` request, and what makes its stored answer.
pub(super) struct Once {
    pub claim: Claim,
    pub encoder: Arc<Encoder>,
    /// For a `Reply`: the rules of its headers and cookies, and the keys of the
    /// databases.
    pub rules: Arc<out::Rules>,
    pub keys: Arc<once_kept::Keys>,
}

/// Values that are made one after the other. `vector2._loop` does the waiting.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Steps {
    makers: Arc<[Maker]>,
    made: Mutex<Made>,
    /// The values of the application, for a request.
    app: Option<Arc<Made>>,
    caller: Option<Py<PyAny>>,
    /// The declared headers and cookies, for guards and arounds: two dicts.
    pub(super) sent: Option<Py<PyTuple>>,
    /// The verified caller, as it counts for this request.
    pub(crate) who: Option<Verified>,
    /// The rule sets of `only` of the route or work; None without such rules.
    pub(crate) sets: Option<Py<PyTuple>>,
    /// How many module calls lead to this request, and its end.
    pub(crate) lineage: (u8, Option<Instant>),
    target: Option<Target>,
    /// A request with an `Idempotency-Key` on a route with `once=True`.
    pub(super) once: Option<Box<Once>>,
    /// Set in a service of a split app.
    pub(super) carry: Option<Arc<Carry>>,
    /// The record of the request, for the trace of those calls.
    pub(super) trace: Option<Arc<Trace>>,
    /// The app sends or reads events, so the request gets a `Scope`.
    pub(crate) flows: bool,
    /// Made at the first ask, when a module wants it. Ended with the request.
    asker: OnceLock<Py<Asker>>,
}

impl Steps {
    pub fn of_app(makers: Arc<[Maker]>) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: None,
            caller: None,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: None,
            once: None,
            carry: None,
            trace: None,
            flows: false,
            asker: OnceLock::new(),
        }
    }

    pub fn of_request(
        makers: Arc<[Maker]>,
        app: Arc<Made>,
        caller: Option<Py<PyAny>>,
        operation: Arc<Operation>,
        scopes: Scopes,
        call: Py<PyAny>,
        args: Vec<Py<PyAny>>,
    ) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: Some(app),
            caller,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: Some(Target {
                runs: Runs::Route(operation, call, args),
                wraps: scopes.wraps,
                asks: scopes.asks,
                calls: scopes.calls,
                early: scopes.early,
                hooks: scopes.hooks,
            }),
            once: None,
            carry: None,
            trace: None,
            flows: false,
            asker: OnceLock::new(),
        }
    }

    /// The steps of one run of work. It has the scope of a command.
    pub fn of_work(
        makers: Arc<[Maker]>,
        app: Arc<Made>,
        caller: Option<Py<PyAny>>,
        method: Arc<WorkMethod>,
        given: Vec<Option<Py<PyAny>>>,
        (asks, calls): (bool, bool),
    ) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: Some(app),
            caller,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: Some(Target {
                runs: Runs::Work(method, given),
                wraps: true,
                asks,
                calls,
                early: false,
                hooks: None,
            }),
            once: None,
            carry: None,
            trace: None,
            flows: false,
            asker: OnceLock::new(),
        }
    }

    pub fn made(&self) -> MutexGuard<'_, Made> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(&self, read: impl FnOnce(&Parts<'_>) -> PyResult<T>) -> PyResult<T> {
        let made = self.made();
        read(&match &self.app {
            Some(app) => Parts {
                app,
                request: &made,
                caller: self.caller.as_ref(),
            },
            None => Parts {
                app: &made,
                request: &[],
                caller: None,
            },
        })
    }

    fn current(&self) -> Option<&Maker> {
        self.makers.get(self.made().len())
    }
}

#[pymethods]
impl Steps {
    /// Makes values until one has to be waited for: 1 is awaited, 2 is a
    /// generator, 3 an async generator. None: all are made.
    fn advance<'py>(&self, py: Python<'py>) -> PyResult<Option<(u8, Bound<'py, PyAny>)>> {
        while let Some(maker) = self.current() {
            // Not locked while Python runs.
            let args = self.with(|parts| maker.arguments(py, parts))?;
            let (how, value) = maker.begin(py, &args)?;
            if how != How::Returns {
                return Ok(Some((how as u8, value)));
            }
            self.keep(&value)?;
        }
        Ok(None)
    }

    /// The value that was waited for.
    fn keep(&self, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let Some(maker) = self.current() else {
            return Err(PyRuntimeError::new_err("every value is made already"));
        };
        let attributes = self.with(|parts| maker.attributes(value.py(), parts))?;
        maker.finish(value, &attributes)?;
        self.made().push(value.clone().unbind());
        Ok(())
    }

    /// What is being made, for an error message.
    fn note(&self) -> String {
        self.current().map_or_else(String::new, |maker| {
            let users = match &*maker.used_by {
                "" => "nothing",
                users => users,
            };
            format!("while starting {}, used by {users}", maker.name)
        })
    }

    /// The name of the handler.
    #[getter]
    fn name(&self) -> &str {
        match self.target.as_ref().map(|target| &target.runs) {
            Some(Runs::Route(operation, ..)) => &operation.name,
            Some(Runs::Work(method, _)) => &method.info.name,
            None => "the app",
        }
    }

    /// The name of `lock=` of the command, for `vector2._loop`.
    #[getter]
    fn lock(&self, py: Python<'_>) -> Option<Py<pyo3::types::PyString>> {
        match self.target.as_ref().map(|target| &target.runs) {
            Some(Runs::Route(operation, ..)) => operation.lock.as_ref().map(|name| name.clone_ref(py)),
            _ => None,
        }
    }

    /// Whether `vector2._loop.around` is entered around the handler.
    #[getter]
    fn wraps(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.wraps)
    }

    /// Whether there is nothing to stack around the handler but the scope of the
    /// modules: no value that is waited for or closed, no guard or around, no
    /// `once`, no `lock=`, no events. Then `vector2._loop` only enters the scope,
    /// runs and leaves.
    #[getter]
    fn plain(&self) -> bool {
        let Some(target) = &self.target else { return false };
        let locked = matches!(&target.runs, Runs::Route(operation, ..) if operation.lock.is_some());
        let stacked = target.early || target.hooks.is_some() || self.once.is_some() || self.flows || locked;
        target.wraps && !stacked && self.makers.iter().all(Maker::returns)
    }

    /// Whether the scope is entered before the providers of the request.
    #[getter]
    fn early(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.early)
    }

    /// The guards and arounds of the route, or None.
    #[getter]
    fn hooks(&self, py: Python<'_>) -> Option<Py<Hooks>> {
        let hooks = self.target.as_ref()?.hooks.as_ref()?;
        Some(hooks.clone_ref(py))
    }

    /// The scope of the events of this request. None when the app has none. A
    /// command that is wrapped holds what it sends until it has committed.
    #[getter]
    fn sending(&self) -> Option<Scope> {
        if !self.flows {
            return None;
        }
        let tenant = self.who.as_ref().map(|who| who.tenant().into());
        let writes = self.writes();
        let wrapped = self.wraps() || self.target.as_ref().is_some_and(|one| one.hooks.is_some());
        let scope = Scope::new(tenant, writes == Some(false), writes == Some(true) && wrapped);
        Some(match &self.who {
            Some(who) => scope.of(who.user().into(), who.identity.account().copied()),
            None => scope,
        })
    }

    /// Whether the handler returns a `Flow` that becomes the answer.
    #[getter]
    fn passes(&self) -> bool {
        let runs = self.target.as_ref().map(|target| &target.runs);
        matches!(runs, Some(Runs::Route(operation, ..)) if operation.passes)
    }

    /// The claim of `once`, for `vector2._loop`; None without a key.
    #[getter]
    fn once(&self) -> Option<(usize, &str, &str, &str, &str, &str, u32)> {
        self.once.as_ref().map(|once| once.claim.parts())
    }

    /// The answer of a command with `once`, encoded now so that it is stored
    /// before the commit, in the database `entry`. Too large, or a cookie and no
    /// key to seal it: the command fails and nothing is saved.
    fn stored(&self, py: Python<'_>, result: &Bound<'_, PyAny>, entry: &str) -> PyResult<Stored> {
        let Some(once) = &self.once else {
            return Err(PyRuntimeError::new_err("this request has no key"));
        };
        let operation = self.target.as_ref().and_then(|target| match &target.runs {
            Runs::Route(operation, ..) => Some(operation),
            Runs::Work(..) => None,
        });
        // The fields that the route promises, so no secret gets into the table.
        let promise = operation.and_then(|operation| operation.promise.as_deref());
        let out = operation.and_then(|operation| operation.out.as_deref());
        let out = out.filter(|out| result.get_type().is(out.classes.reply.bind(py)));
        let (body, reply) = match out {
            Some(out) => {
                let response = out::reply(out, &once.rules, &once.encoder, promise, result)?;
                let row = once_kept::write(&response, &once.keys, entry, once.claim.row())
                    .map_err(PyRuntimeError::new_err)?;
                (row, Some(kept(response)))
            }
            None => {
                let json = match promise {
                    Some(promise) => once.encoder.encode_promised(result, promise)?,
                    None => once.encoder.encode(result)?,
                };
                (json, None)
            }
        };
        let most = once.claim.keeping.1;
        if body.len() > most {
            let text = format!(
                "the answer has {} bytes, and an Idempotency-Key keeps at most {most} \
                 ([limits] once_answer_bytes), so nothing was saved",
                body.len()
            );
            let error = py.import("vector2.errors")?.getattr("TooLarge")?.call1((text,))?;
            return Err(PyErr::from_value(error));
        }
        let mut stored = Stored::new(body.into());
        stored.reply = reply;
        if let Some(operation) = operation.filter(|operation| !operation.after.is_empty()) {
            let value = out::heard_of(operation.out.as_deref(), result.clone())?;
            stored.first = Some(value.unbind());
        }
        Ok(stored)
    }

    /// The stored answer of the first run, as it goes out again.
    fn replay(&self, body: Vec<u8>, entry: &str) -> PyResult<Stored> {
        if !once_kept::is_reply(&body) {
            return Ok(Stored::new(body.into()));
        }
        let response = self.once.as_ref().and_then(|once| once_kept::read(&body, &once.keys, entry, once.claim.row()));
        let Some(response) = response else {
            return Err(PyRuntimeError::new_err(
                "the stored answer of this Idempotency-Key cannot be opened. Was the encryption_key of the \
                 database changed without old_encryption_keys? The command was not run again.",
            ));
        };
        let mut stored = Stored::new(Default::default());
        stored.reply = Some(kept(response));
        Ok(stored)
    }

    /// What a `Call` says after the caller: the headers and the cookies.
    #[getter]
    fn sent(&self, py: Python<'_>) -> Py<PyTuple> {
        match &self.sent {
            Some(sent) => sent.clone_ref(py),
            None => PyTuple::empty(py).unbind(),
        }
    }

    /// The verified caller, or None.
    #[getter]
    fn caller(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.caller.as_ref().map(|caller| caller.clone_ref(py))
    }

    /// For whom the `@db` calls of this request run (`vector2._rights.Rights`).
    /// None in an app without rules with `only`.
    #[getter]
    fn rights<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        static RIGHTS: PyOnceLock<Py<PyType>> = PyOnceLock::new();
        let Some(sets) = &self.sets else {
            return Ok(None);
        };
        // A public route and work without a user have none.
        let user = self.who.as_ref().map(Verified::user).filter(|user| !user.is_empty());
        let permissions: Vec<&str> =
            self.who.as_ref().map_or_else(Vec::new, |who| who.permissions().collect());
        RIGHTS
            .import(py, "vector2._rights", "Rights")?
            .call1((sets.clone_ref(py), user, PyTuple::new(py, permissions)?))
            .map(Some)
    }

    /// `(tag, tenant, user, permissions, seconds left, depth, traceparent)`, for the calls to other
    /// services. None when the whole app runs here.
    #[getter]
    fn carry<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyTuple>>> {
        let Some(carry) = &self.carry else {
            return Ok(None);
        };
        let who = self.who.as_ref();
        let permissions: Vec<&str> = who.map_or_else(Vec::new, |who| who.permissions().collect());
        // A stream or a session has no end of its own: each of its calls gets the
        // whole time, which a negative number says.
        let left = match self.lineage.1 {
            Some(until) => until.saturating_duration_since(Instant::now()).as_secs_f64(),
            None if self.writes().is_none() => -carry.deadline.as_secs_f64(),
            None => carry.deadline.as_secs_f64(),
        };
        (
            &*carry.tag,
            who.map_or("", Verified::tenant),
            who.map_or("", Verified::user),
            PyTuple::new(py, permissions)?,
            left,
            self.lineage.0,
            self.trace.as_ref().and_then(|trace| trace.context()).map_or_else(String::new, |one| one.to_text()),
        )
            .into_pyobject(py)
            .map(Some)
    }

    /// Whether the handler may call a contract of another feature.
    #[getter]
    fn calls(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.calls)
    }

    /// True: a command, so what it changes is one transaction. False: a query,
    /// which only reads. None: a stream or a session, which may write, each call
    /// for itself.
    #[getter]
    fn writes(&self) -> Option<bool> {
        let operation = match &self.target.as_ref()?.runs {
            Runs::Route(operation, ..) => operation,
            Runs::Work(..) => return Some(true),
        };
        // A query with a body is served with the method QUERY.
        let reads = matches!(operation.method.as_str(), "GET" | "QUERY");
        (!operation.live()).then_some(!reads)
    }

    /// The tenant of the verified caller.
    #[getter]
    fn tenant(&self) -> Option<&str> {
        self.who.as_ref().map(Verified::tenant)
    }

    /// The asker of this request, made at the first ask. None when no module wants
    /// one, or the request has no verified caller.
    #[getter]
    fn asker(&self, py: Python<'_>) -> PyResult<Option<Py<Asker>>> {
        if !self.target.as_ref().is_some_and(|target| target.asks) {
            return Ok(None);
        }
        if let Some(asker) = self.asker.get() {
            return Ok(Some(asker.clone_ref(py)));
        }
        let Some(who) = &self.who else {
            return Ok(None);
        };
        let (depth, until) = self.lineage;
        let made = Py::new(py, Asker::open(who.clone(), depth, until)?)?;
        Ok(Some(self.asker.get_or_init(|| made).clone_ref(py)))
    }

    /// Ends the asker of this request. Called when the request ends.
    fn close_asker(&self) {
        if let Some(asker) = self.asker.get() {
            asker.get().end();
        }
    }

    /// Whether the result of `run` has to be awaited.
    #[getter]
    fn is_async(&self) -> bool {
        match self.target.as_ref().map(|target| &target.runs) {
            Some(Runs::Route(operation, ..)) => operation.is_async,
            Some(Runs::Work(method, _)) => method.waits,
            None => false,
        }
    }

    /// The rules of the route, to be awaited inside `around` and before `run`.
    /// None: the route has none.
    fn rules<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(Target { runs: Runs::Route(operation, _, args), .. }) = &self.target else {
            return Ok(None);
        };
        let Some(guard) = &operation.rules else {
            return Ok(None);
        };
        let rules = self.with(|parts| {
            let rules = guard.rules.iter().map(|&from| parts.get(py, from));
            rules.collect::<PyResult<Vec<_>>>()
        })?;
        let keys = guard.keys.iter().map(|&at| args[at].clone_ref(py));
        let body = guard.body.map(|at| args[at].clone_ref(py));
        guard
            .check
            .bind(py)
            .call1((
                guard.spec.clone_ref(py),
                PyList::new(py, rules)?,
                self.caller.as_ref().map(|caller| caller.clone_ref(py)),
                PyList::new(py, keys)?,
                body,
                self.writes(),
            ))
            .map(Some)
    }

    /// Calls the handler.
    fn run<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let Some(target) = &self.target else {
            return Err(PyRuntimeError::new_err(
                intern!(py, "there is no handler").to_string(),
            ));
        };
        match &target.runs {
            Runs::Route(operation, call, args) => {
                let args = self.with(|parts| {
                    let sources = operation.sources.iter().zip(args);
                    sources
                        .map(|(source, arg)| match source {
                            Source::Injected(from @ From::Request(_)) => parts.get(py, *from),
                            _ => Ok(arg.bind(py).clone()),
                        })
                        .collect::<PyResult<Vec<_>>>()
                })?;
                invoke::call(call.bind(py), &args, None)
            }
            Runs::Work(method, given) => self.run_work(py, method, given),
        }
    }
}

impl Steps {
    /// Calls a marked method with every argument by its name.
    fn run_work<'py>(
        &self,
        py: Python<'py>,
        method: &WorkMethod,
        given: &[Option<Py<PyAny>>],
    ) -> PyResult<Bound<'py, PyAny>> {
        let (object, names, args) = self.with(|parts| {
            let object = parts.get(py, method.this)?;
            let mut names = Vec::with_capacity(given.len());
            let mut args = Vec::with_capacity(given.len());
            for (one, given) in method.args.iter().zip(given) {
                let value = match &one.from {
                    WorkArg::Given(..) | WorkArg::Handed(_) | WorkArg::Passed(_) => match given {
                        Some(value) => value.bind(py).clone(),
                        None => continue,
                    },
                    WorkArg::Caller => parts.get(py, From::Caller)?,
                    WorkArg::Injected(from) => parts.get(py, *from)?,
                };
                names.push(one.name.clone_ref(py));
                args.push(value);
            }
            Ok((object, names, args))
        })?;
        let function = object.getattr(&*method.function)?;
        let names = PyTuple::new(py, names)?;
        invoke::call(&function, &args, (!args.is_empty()).then_some(&names))
    }
}
