//! The values of one request, made one after the other, and its handler.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use v2_inject::From;
use v2_security::Verified;

use super::asker::Asker;
use super::make::{Made, Maker, Parts};
use crate::bridge::invoke;
use crate::declare::{How, Operation, Source};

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
    /// The verified caller, as it counts for this request.
    pub(crate) who: Option<Verified>,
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
            who: None,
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
            who: None,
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
