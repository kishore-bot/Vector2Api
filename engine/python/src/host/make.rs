//! Makes the values of the graph, for the application or for one request.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyList, PyString, PyTuple};
use v2_inject::{From, Kind, Plan, Step};

use super::asker::Asker;
use super::{contract, reach};
use crate::bridge::invoke;
use crate::declare::{ContractSpec, How, Operation, PyWorld, Source, type_name};
use crate::values::Caller;

/// The values that exist, by number.
pub(crate) type Made = Vec<Py<PyAny>>;

/// A step of the plan with the Python objects that it works on.
pub(crate) struct Maker {
    name: String,
    /// `Orders.store, Mailer.pool`, for messages.
    used_by: String,
    source: Origin,
    names: Py<PyTuple>,
    arguments: Vec<From>,
    attributes: Vec<(Py<PyString>, From)>,
}

enum Origin {
    Ready(Py<PyAny>),
    List,
    Class(Py<PyAny>),
    Function(Py<PyAny>, How, Promise),
    /// The class of a module, and the entry name that it is made with.
    Entry(Py<PyAny>, Py<PyString>),
    /// Stands for a contract. Made from the service, which is its one argument.
    Contract {
        spec: Arc<ContractSpec>,
        /// The classes that the service reaches.
        reached: Vec<Py<PyAny>>,
        dev: bool,
    },
}

/// What a function said that it gives. It is checked, because the values of a
/// wrong one would fail much later.
enum Promise {
    Class(Py<PyAny>),
    /// A Protocol, and its members.
    Protocol(Py<PyAny>, Vec<Py<PyString>>),
}

/// Where the parts of a value come from.
struct Parts<'a> {
    app: &'a [Py<PyAny>],
    request: &'a [Py<PyAny>],
    caller: Option<&'a Py<PyAny>>,
}

impl Parts<'_> {
    fn get<'py>(&self, py: Python<'py>, from: From) -> PyResult<Bound<'py, PyAny>> {
        let found = match from {
            From::App(at) => self.app.get(at as usize),
            From::Request(at) => self.request.get(at as usize),
            From::Caller => self.caller,
        };
        let missing = || PyRuntimeError::new_err("a value is used before it is made");
        found
            .map(|value| value.bind(py).clone())
            .ok_or_else(missing)
    }
}

/// The steps with their Python objects. `used_by` is known for the start only.
pub(crate) fn makers(
    world: &PyWorld<'_, '_>,
    steps: &[Step],
    start: Option<&Plan>,
) -> PyResult<Arc<[Maker]>> {
    let py = world.tools.py;
    let one = |(at, step): (usize, &Step)| {
        let provider = &step.provider;
        let object = || {
            let source = &world.sources[provider.source as usize];
            (source.object.clone().unbind(), source.how)
        };
        let source = match provider.kind {
            Kind::Object | Kind::Settings => Origin::Ready(object().0),
            Kind::Class | Kind::Unit => Origin::Class(object().0),
            Kind::List => Origin::List,
            Kind::Module => {
                let entry = provider.label.as_deref().unwrap_or_default();
                Origin::Entry(object().0, PyString::new(py, entry).unbind())
            }
            Kind::Function => {
                let (function, how) = object();
                let gives = &world.types[provider.gives as usize];
                let promise = if world.tools.is_protocol(gives) {
                    let names = world.tools.members_of(gives)?;
                    let names = names.iter().map(|name| PyString::intern(py, name).unbind());
                    Promise::Protocol(gives.clone().unbind(), names.collect())
                } else {
                    Promise::Class(gives.clone().unbind())
                };
                Origin::Function(function, how, promise)
            }
            // Only the start has them: a contract is one for the whole app.
            Kind::Contract => Origin::Contract {
                spec: world.contract_spec(provider.source),
                reached: reach::behind(world, steps, at),
                dev: world.config.flavor == "dev",
            },
            Kind::Caller => unreachable!("the caller is not made"),
        };
        let name = |name: &String| PyString::intern(py, name);
        Ok(Maker {
            name: provider.name.clone(),
            used_by: start.map_or_else(String::new, |plan| plan.used_by(at).join(", ")),
            source,
            names: PyTuple::new(py, step.arguments.iter().map(|(text, _)| name(text)))?.unbind(),
            arguments: step.arguments.iter().map(|(_, from)| *from).collect(),
            attributes: step
                .attributes
                .iter()
                .map(|(text, from)| (name(text).unbind(), *from))
                .collect(),
        })
    };
    steps.iter().enumerate().map(one).collect()
}

impl Maker {
    /// Calls the source. Unless it returns its value, the result has to be
    /// awaited or entered first.
    fn begin<'py>(
        &self,
        py: Python<'py>,
        args: &[Bound<'py, PyAny>],
    ) -> PyResult<(How, Bound<'py, PyAny>)> {
        let names = (!args.is_empty()).then(|| self.names.bind(py));
        Ok(match &self.source {
            Origin::Ready(value) => (How::Returns, value.bind(py).clone()),
            Origin::List => (How::Returns, PyList::new(py, args)?.into_any()),
            Origin::Class(class) => (How::Returns, invoke::call(class.bind(py), args, names)?),
            Origin::Function(function, how, _) => {
                (*how, invoke::call(function.bind(py), args, names)?)
            }
            Origin::Entry(class, entry) => (How::Returns, class.bind(py).call1((entry,))?),
            Origin::Contract { spec, reached, dev } => {
                let made = contract::make(spec, &args[0], reached, *dev)?;
                (How::Returns, made)
            }
        })
    }

    fn arguments<'py>(
        &self,
        py: Python<'py>,
        parts: &Parts<'_>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let arguments = self.arguments.iter();
        arguments.map(|from| parts.get(py, *from)).collect()
    }

    fn attributes<'py>(
        &self,
        py: Python<'py>,
        parts: &Parts<'_>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let attributes = self.attributes.iter();
        attributes.map(|(_, from)| parts.get(py, *from)).collect()
    }

    fn finish(&self, made: &Bound<'_, PyAny>, attributes: &[Bound<'_, PyAny>]) -> PyResult<()> {
        let py = made.py();
        for ((name, _), value) in self.attributes.iter().zip(attributes) {
            made.setattr(name.bind(py), value)?;
        }
        let Origin::Function(_, _, promise) = &self.source else {
            return Ok(());
        };
        let gave = || type_name(made.get_type().as_any());
        match promise {
            Promise::Class(class) if !made.is_instance(class.bind(py))? => {
                Err(PyTypeError::new_err(format!(
                    "{} gave {}, not {}",
                    self.name,
                    gave(),
                    type_name(class.bind(py))
                )))
            }
            Promise::Protocol(protocol, members) => {
                let mut missing = Vec::new();
                for member in members {
                    if !made.hasattr(member.bind(py))? {
                        missing.push(member.to_string());
                    }
                }
                if missing.is_empty() {
                    return Ok(());
                }
                Err(PyTypeError::new_err(format!(
                    "{} gave {}, which has no {} of {}",
                    self.name,
                    gave(),
                    missing.join(", "),
                    type_name(protocol.bind(py))
                )))
            }
            Promise::Class(_) => Ok(()),
        }
    }
}

/// Makes the values of a request whose steps never wait.
pub(crate) fn make_now(
    py: Python<'_>,
    makers: &[Maker],
    app: &[Py<PyAny>],
    caller: Option<&Py<PyAny>>,
) -> PyResult<Made> {
    let mut made = Vec::with_capacity(makers.len());
    for maker in makers {
        let parts = Parts {
            app,
            request: &made,
            caller,
        };
        let (args, attributes) = (maker.arguments(py, &parts)?, maker.attributes(py, &parts)?);
        let (_, value) = maker.begin(py, &args)?;
        maker.finish(&value, &attributes)?;
        made.push(value.unbind());
    }
    Ok(made)
}

/// The handler that runs once the values of its request are made.
struct Target {
    operation: Arc<Operation>,
    wraps: bool,
    /// It may call a contract, which needs the tenant of the request.
    calls: bool,
    /// A module in use wants the asker of this request.
    asks: bool,
    call: Py<PyAny>,
    /// What a step of the request makes is still None here.
    args: Vec<Py<PyAny>>,
}

/// Values that are made one after the other. `vector2._loop` does the waiting.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Steps {
    makers: Arc<[Maker]>,
    made: Mutex<Made>,
    /// The values of the application, for a request.
    app: Option<Arc<Made>>,
    caller: Option<Py<PyAny>>,
    /// The number of the verified caller (its position in the known callers).
    pub(crate) caller_id: Option<u32>,
    /// How many module calls lead to this request, and its end.
    pub(crate) lineage: (u8, Option<Instant>),
    target: Option<Target>,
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
            caller_id: None,
            lineage: (0, None),
            target: None,
            asker: OnceLock::new(),
        }
    }

    pub fn of_request(
        makers: Arc<[Maker]>,
        app: Arc<Made>,
        caller: Option<Py<PyAny>>,
        operation: Arc<Operation>,
        // (wraps, asks, calls): what `vector2._loop` enters around the handler,
        // whether the request keeps an asker, and whether it keeps its tenant.
        (wraps, asks, calls): (bool, bool, bool),
        call: Py<PyAny>,
        args: Vec<Py<PyAny>>,
    ) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: Some(app),
            caller,
            caller_id: None,
            lineage: (0, None),
            target: Some(Target {
                operation,
                wraps,
                asks,
                calls,
                call,
                args,
            }),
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
        self.target
            .as_ref()
            .map_or("the app", |target| &target.operation.name)
    }

    /// Whether `vector2._loop.around` is entered around the handler.
    #[getter]
    fn wraps(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.wraps)
    }

    /// Whether the handler may call a contract of another feature.
    #[getter]
    fn calls(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.calls)
    }

    /// True: a command, so what it changes is one transaction. False: a query,
    /// which only reads. None: a stream, which may write, each call for itself.
    #[getter]
    fn writes(&self) -> Option<bool> {
        let operation = &self.target.as_ref()?.operation;
        // A query with a body is served with the method QUERY.
        let reads = matches!(operation.method.as_str(), "GET" | "QUERY");
        (!operation.streams).then_some(!reads)
    }

    /// The tenant of the verified caller.
    #[getter]
    fn tenant(&self, py: Python<'_>) -> PyResult<Option<String>> {
        let Some(caller) = &self.caller else {
            return Ok(None);
        };
        Ok(Some(caller.bind(py).cast::<Caller>()?.get().tenant.clone()))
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
        let (Some(caller), Some(id)) = (&self.caller, self.caller_id) else {
            return Ok(None);
        };
        let (depth, until) = self.lineage;
        let made = Py::new(py, Asker::open(id, caller.bind(py).cast::<Caller>()?.get(), depth, until)?)?;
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
        self.target
            .as_ref()
            .is_some_and(|target| target.operation.is_async)
    }

    /// Calls the handler.
    fn run<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let Some(target) = &self.target else {
            return Err(PyRuntimeError::new_err(
                intern!(py, "there is no handler").to_string(),
            ));
        };
        let args = self.with(|parts| {
            let sources = target.operation.sources.iter().zip(&target.args);
            sources
                .map(|(source, arg)| match source {
                    Source::Injected(from @ From::Request(_)) => parts.get(py, *from),
                    _ => Ok(arg.bind(py).clone()),
                })
                .collect::<PyResult<Vec<_>>>()
        })?;
        invoke::call(target.call.bind(py), &args, None)
    }
}
