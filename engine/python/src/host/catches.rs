//! Hands an error of a route to its `@on_error` method, and sends what the
//! method gives back. The method runs like work: injected, in a scope of its
//! own, after the request has been rolled back.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use http::StatusCode;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyType};
use tokio::sync::oneshot;
use v2_core::error::fault_response;
use super::tag;
use v2_core::Response;
use v2_security::Verified;

use crate::bridge::encode::Encoder;
use super::results::public;
use super::server::By;
use super::server::{Handler, Server};
use super::steps::Steps;
use super::who::caller_object;
use crate::bridge::inbox::Answer;
use crate::bridge::invoke;
use crate::bridge::promise::Promise;
use crate::declare::{Passed, Takes, WorkArg};

/// One class that a route's errors are compared with.
pub(super) struct Catch {
    class: Py<PyAny>,
    own: Own,
    /// The place of the method in `Server::faults`.
    run: usize,
}

pub(super) type Catches = Arc<[Catch]>;

/// `status=`, and what goes out of a dataclass of the app with it.
type Own = Option<(u16, Arc<Promise>)>;

/// What counts for the routes of one feature: its own methods first, then those
/// of the app. None: the route has none, and pays nothing.
pub(super) fn table(py: Python<'_>, takes: &[&Takes], feature: Option<u32>) -> Option<Catches> {
    let own = feature.into_iter().map(Some).chain([None]);
    let found: Vec<Catch> = own
        .flat_map(|scope| {
            let all = takes.iter().enumerate();
            all.filter(move |(_, one)| one.feature == scope)
        })
        .flat_map(|(run, one)| {
            one.classes.iter().map(move |class| Catch {
                class: class.clone_ref(py),
                own: one.own.clone(),
                run,
            })
        })
        .collect();
    (!found.is_empty()).then(|| found.into())
}

/// The method for an error of this class: the most special class wins. A
/// `VectorError` has its answer already, so `@on_error(Exception)` leaves it.
fn find<'a>(catches: &'a [Catch], class: &Bound<'_, PyType>, public: bool) -> Option<&'a Catch> {
    let py = class.py();
    let exception = py.get_type::<pyo3::exceptions::PyException>();
    for above in class.mro() {
        if public && above.is(&exception) {
            return None;
        }
        if let Some(found) = catches.iter().find(|one| one.class.is(&above)) {
            return Some(found);
        }
    }
    None
}

/// Whether an `@on_error` method of the table takes `class`.
pub(super) fn takes_class(catches: &[Catch], class: &Bound<'_, PyType>) -> bool {
    find(catches, class, true).is_some()
}

/// The request whose error no method took.
pub(super) type Untaken = Option<(PyErr, oneshot::Sender<Answer>)>;

impl Server {
    /// Starts the `@on_error` method for this error, which then answers. Gives the
    /// error and the reply back when there is none.
    pub(super) fn catch(
        &self,
        py: Python<'_>,
        handler: &Handler,
        error: PyErr,
        reply: oneshot::Sender<Answer>,
        by: By<'_>,
    ) -> PyResult<Untaken> {
        let Some(catches) = &handler.catches else {
            return Ok(Some((error, reply)));
        };
        let closed = py.import("vector2.errors")?.getattr("SessionClosed")?;
        if self.is_cancelled(py, &error) || error.is_instance(py, &closed) {
            return Ok(Some((error, reply)));
        }
        let public = error.is_instance(py, self.event_loop.public_error.bind(py));
        let Some(catch) = find(catches, &error.get_type(py), public) else {
            return Ok(Some((error, reply)));
        };
        // A fault of the app is in the log with its first traceback, also when a
        // method makes an answer of it.
        if !public {
            self.report(py, &handler.operation.name, error.clone_ref(py))?;
        }
        let name = &self.faults[catch.run].method.info.name;
        let caught = Caught {
            reply: Mutex::new(Some(reply)),
            own: catch.own.clone(),
            encoder: self.encoder.clone(),
            public_error: self.event_loop.public_error.clone_ref(py),
            failed: self.event_loop.failed.clone_ref(py),
            name: name.clone(),
        };
        let caught = Bound::new(py, caught)?;
        if let Err(broken) = self.run_fault(py, handler, catch.run, error, by, &caught) {
            caught.get().failed(py, broken)?;
        }
        Ok(None)
    }

    fn run_fault(
        &self,
        py: Python<'_>,
        handler: &Handler,
        run: usize,
        error: PyErr,
        (who, depth): By<'_>,
        caught: &Bound<'_, Caught>,
    ) -> PyResult<()> {
        let runnable = &self.faults[run];
        let caller = who.map(|who| caller_object(py, who)).transpose()?;
        let passed = |wanted: Passed| -> PyResult<Py<PyAny>> {
            let someone = || caller.as_ref().map(|caller| caller.clone_ref(py));
            Ok(match wanted {
                Passed::Error => error.value(py).clone().into_any().unbind(),
                Passed::Caller => someone().unwrap_or_else(|| py.None()),
                Passed::Call => {
                    let operation = &handler.operation;
                    let class = py.import("vector2.hooks")?.getattr("Call")?;
                    class
                        .call1((
                            &operation.name,
                            operation.method.as_str(),
                            &operation.path,
                            someone(),
                        ))?
                        .unbind()
                }
            })
        };
        let given = runnable.method.args.iter().map(|one| match one.from {
            WorkArg::Passed(wanted) => passed(wanted).map(Some),
            _ => Ok(None),
        });
        let given = given.collect::<PyResult<Vec<_>>>()?;
        let mut steps = Steps::of_work(
            runnable.makers.clone(),
            self.values.clone(),
            caller.as_ref().map(|caller| caller.clone_ref(py)),
            runnable.method.clone(),
            given,
            (self.asks_work, runnable.calls),
        );
        steps.who = who.cloned();
        steps.sets = runnable.sets.as_ref().map(|sets| sets.clone_ref(py));
        steps.flows = self.flows.is_some();
        steps.carry = runnable.carry.clone();
        steps.late = self.late.as_ref().map(|late| (late.clone(), runnable.late.clone()));
        steps.lineage = (depth, Some(Instant::now() + self.deadline));
        let steps = Bound::new(py, steps)?.into_any();
        let seconds = self.deadline.as_secs_f64().into_pyobject(py)?.into_any();
        let run = self.event_loop.caught.bind(py);
        let coroutine = invoke::call(run, &[steps, caught.clone().into_any(), seconds], None)?;
        self.task(coroutine).map(drop)
    }

    /// A request that the engine refused before Python saw it, for a route with
    /// `@on_error(Invalid)`.
    pub(super) fn refused(
        &self,
        py: Python<'_>,
        handler: usize,
        who: Option<&Verified>,
        response: Response,
        reply: oneshot::Sender<Answer>,
    ) -> PyResult<()> {
        let handler = &self.handlers[handler];
        let error = match invalid_of(py, &response.body) {
            Ok(Some(error)) => error,
            // Another 422, such as a code of a module: it goes out as it is.
            Ok(None) => {
                let _ = reply.send(Answer::Full(response));
                return Ok(());
            }
            Err(broken) => {
                let _ = reply.send(Answer::Full(response));
                return self.report(py, &handler.operation.name, broken);
            }
        };
        if let Some((_, reply)) = self.catch(py, handler, error, reply, (who, 0))? {
            let _ = reply.send(Answer::Full(response));
        }
        Ok(())
    }
}

/// The `Invalid` that says what the engine was about to answer. None: the answer
/// is not about wrong input.
fn invalid_of(py: Python<'_>, body: &[u8]) -> PyResult<Option<PyErr>> {
    let value = py.import("json")?.call_method1("loads", (body,))?;
    let error = value.get_item("error")?;
    if error.get_item("code")?.extract::<String>()? != "E_VALIDATION" {
        return Ok(None);
    }
    let errors = py.import("vector2.errors")?;
    let class = errors.getattr("Problem")?;
    let fields = PyList::empty(py);
    if let Ok(found) = error.get_item("fields") {
        for one in found.try_iter()? {
            let one = one?.cast_into::<PyDict>()?;
            let kwargs = PyDict::new(py);
            for (name, value) in one.iter() {
                let name: String = name.extract()?;
                kwargs.set_item(if name == "in" { "place" } else { &name }, value)?;
            }
            fields.append(class.call((), Some(&kwargs))?)?;
        }
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("fields", fields)?;
    let made = errors.getattr("Invalid")?.call((error.get_item("message")?,), Some(&kwargs))?;
    Ok(Some(PyErr::from_value(made)))
}

/// Where the result of one `@on_error` method goes.
#[pyclass(frozen)]
pub(super) struct Caught {
    reply: Mutex<Option<oneshot::Sender<Answer>>>,
    own: Own,
    encoder: Arc<Encoder>,
    public_error: Py<PyAny>,
    failed: Py<PyAny>,
    name: String,
}

impl Caught {
    fn send(&self, response: Response) {
        let reply = self.reply.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(reply) = reply {
            // Fails when the client has left in the meantime.
            let _ = reply.send(Answer::Full(response));
        }
    }

    fn response(&self, value: &Bound<'_, PyAny>) -> PyResult<Response> {
        let py = value.py();
        if value.is_instance(self.public_error.bind(py))? {
            return public(&PyErr::from_value(value.clone()), py, &self.encoder);
        }
        let dataclasses = py.import("dataclasses")?;
        let own = !value.is_instance_of::<PyType>()
            && dataclasses.call_method1("is_dataclass", (value,))?.is_truthy()?;
        match self.own.as_ref().filter(|_| own) {
            Some((status, promise)) => {
                let mut response = Response::json(self.encoder.encode_promised(value, promise)?);
                response.status = StatusCode::from_u16(*status).unwrap_or(response.status);
                Ok(response)
            }
            None => Err(PyRuntimeError::new_err(format!(
                "{} gave back a {}. Give back a VectorError, or a dataclass with \
                 @on_error(..., status=...).",
                self.name,
                value.get_type().name()?
            ))),
        }
    }
}

#[pymethods]
impl Caught {
    fn answer(&self, value: &Bound<'_, PyAny>) -> PyResult<()> {
        match self.response(value) {
            Ok(response) => {
                self.send(response);
                Ok(())
            }
            Err(broken) => self.failed(value.py(), broken),
        }
    }

    /// An error inside the method: a 500, and in the log.
    #[pyo3(name = "broke")]
    fn raised(&self, py: Python<'_>, error: &Bound<'_, PyAny>) -> PyResult<()> {
        self.failed(py, PyErr::from_value(error.clone()))
    }
}

impl Caught {
    fn failed(&self, py: Python<'_>, error: PyErr) -> PyResult<()> {
        let _current = tag::resumed(py);
        let (id, response) = fault_response();
        self.send(response);
        self.failed.call1(py, (&self.name, error.into_value(py), id))?;
        Ok(())
    }
}
