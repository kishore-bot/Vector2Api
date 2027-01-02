//! Starts the handler of a request.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyTuple};
use v2_core::Error;
use v2_inject::From;
use v2_router::Origin;
use v2_schema::{Data, Value};
use v2_core::pulse::Trace;
use v2_runtime::{Jar, RawRequest, Way};
use v2_security::Verified;

use super::form_in::Filled;
use super::form_in_build;
use super::make::make_now;
use super::once::{Claim, Sent};
use super::server::{Handler, Output, Server, Waiting};
use super::steps::{Once, Scopes, Steps};
use super::tag::{self, Of, Tag};
use super::who::caller_object;
use crate::bridge::cookie_session::CookieSession;
use crate::bridge::inbox::{Answer, Job, Message};
use crate::bridge::invoke;
use crate::bridge::pipe::Sink;
use crate::bridge::session::Session;
use crate::declare::{Operation, Source};
use crate::values::{ClientAddress, LastEventId};

/// How far a handler came at once.
pub(super) enum Started<'py> {
    Value(Bound<'py, PyAny>),
    Task(Bound<'py, PyAny>),
}

/// What the client sent, checked.
struct Input {
    caller: Option<Py<PyAny>>,
    who: Option<Verified>,
    path: Vec<Value>,
    args: Vec<Data>,
    data: Option<Data>,
    client: Option<Box<IpAddr>>,
    last_event_id: Option<Box<str>>,
    language: Option<Arc<str>>,
    session: Option<Py<Session>>,
    /// The `Idempotency-Key` of a route with `once=True`.
    once: Option<Box<Sent>>,
    form: Option<Box<Filled>>,
    raw: Option<Box<RawRequest>>,
    jar: Option<Arc<Jar>>,
    /// How many module calls lead to this request, and its end.
    lineage: (u8, Option<Instant>),
    trace: Option<Arc<Trace>>,
    way: Option<Arc<Way>>,
}

impl Server {
    pub(super) fn begin(slf: &Bound<'_, Self>, job: Job) -> PyResult<()> {
        let (py, this) = (slf.py(), slf.get());
        if job.reply.is_closed() {
            return Ok(());
        }
        if !job.essential && job.since.elapsed() > this.max_wait {
            // Under overload it is better to answer some requests in time than
            // all of them too late.
            let _ = job.reply.send(Answer::Full(Error::Busy.into()));
            return Ok(());
        }
        let (id, at) = (job.id, job.handler);
        let handler = &this.handlers[at];
        let caller = job.who.as_ref().map(|who| caller_object(py, who));
        let input = Input {
            caller: caller.transpose()?,
            who: job.who,
            path: job.path,
            args: job.args,
            data: job.data,
            client: job.client,
            last_event_id: job.last_event_id,
            language: job.language,
            once: job.once,
            form: job.form,
            raw: job.raw,
            jar: job.jar,
            trace: job.trace,
            way: job.way,
            // A stream has no end of its own.
            lineage: (
                job.depth,
                job.until.or_else(|| (!handler.operation.live()).then(|| job.since + this.deadline)),
            ),
            session: match (&handler.operation.session, job.session) {
                (Some(shape), Some(link)) => {
                    let inbox = this.inbox.clone();
                    link.on_change(move || inbox.push(Message::Room(id)));
                    let event_loop = this.event_loop.event_loop.clone_ref(py);
                    let patience = this.patience;
                    let made = Session::new(link, shape.clone(), this.encoder.clone(), event_loop, patience);
                    Some(Py::new(py, made)?)
                }
                _ => None,
            },
        };
        let mut sink = None;
        let output = if handler.operation.streams {
            let event_loop = this.event_loop.event_loop.clone_ref(py);
            let promise = handler.operation.promise.clone();
            let made = Sink::new(this.encoder.clone(), event_loop, job.events, job.reply, promise);
            let made = Bound::new(py, made)?;
            sink = Some(made.clone());
            Output::Stream(made.unbind())
        } else {
            Output::Once(job.reply)
        };
        // Until the answer is made or the task has its context, which copies this.
        let kind = match (input.session.is_some(), handler.operation.streams) {
            (true, _) => "session",
            (false, true) => "stream",
            (false, false) => "request",
        };
        let _tagged = tag::enter(py, Tag::new(job.request, kind, Of::Route(handler.operation.clone())))?;
        let launched = this.launch(py, handler, at, &input, sink);
        // Moved, not copied: only a route with `@on_error`, `@on_success` or a
        // Download keeps the caller.
        let downloads = handler.operation.out.as_ref().is_some_and(|out| out.download);
        let who = input.who.filter(|_| downloads || handler.catches.is_some() || !handler.after.is_empty());
        let depth = input.lineage.0;
        match launched {
            Err(error) => this.end(py, handler, Err(error), output, (who.as_ref(), depth), input.jar.as_deref()),
            Ok(Started::Value(value)) => this.end(py, handler, Ok(value), output, (who.as_ref(), depth), input.jar.as_deref()),
            Ok(Started::Task(task)) => {
                let waiting = Waiting {
                    task: task.clone().unbind(),
                    handler: at,
                    output,
                    who,
                    depth,
                    session: input.session,
                    jar: input.jar,
                };
                this.waiting().insert(id, waiting);
                let done = Done {
                    server: slf.clone().unbind(),
                    id,
                };
                task.call_method1(intern!(py, "add_done_callback"), (done,))?;
                Ok(())
            }
        }
    }

    /// Runs the handler until it returns or has to wait.
    fn launch<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        // The number of the route.
        at: usize,
        input: &Input,
        sink: Option<Bound<'py, Sink>>,
    ) -> PyResult<Started<'py>> {
        let operation = &handler.operation;
        let hooked = handler.hooks.is_some();
        let flows = self.flows.is_some();
        let late = self.late.as_ref().filter(|late| late.missing(&handler.late));
        if late.is_some() || operation.needs.waits || handler.wraps || handler.asks || handler.calls || hooked || flows || operation.passes || operation.session.is_some() {
            let args = self.arguments(py, handler, input, &[])?;
            let sent = hooked.then(|| sent(py, operation, &args)).transpose()?.flatten();
            let mut steps = Steps::of_request(
                handler.makers.clone(),
                self.values.clone(),
                input.caller.as_ref().map(|caller| caller.clone_ref(py)),
                operation.clone(),
                Scopes {
                    wraps: handler.wraps,
                    asks: handler.asks,
                    calls: handler.calls,
                    early: handler.early,
                    hooks: handler.hooks.as_ref().map(|hooks| hooks.clone_ref(py)),
                },
                handler.call.clone_ref(py),
                args.into_iter().map(Bound::unbind).collect(),
            );
            if let (Some(sent), Some(keeping)) = (&input.once, handler.once) {
                // The routes and the handlers have the same numbers.
                let claim = Claim::new(at, operation, input.who.as_ref(), sent, keeping)?;
                steps.once = Some(Box::new(Once {
                    claim,
                    encoder: self.encoder.clone(),
                    rules: self.rules.clone(),
                    keys: self.keys.clone(),
                }));
            }
            steps.sent = sent;
            steps.who = input.who.clone();
            steps.sets = handler.sets.as_ref().map(|sets| sets.clone_ref(py));
            steps.flows = flows || operation.passes;
            steps.lineage = input.lineage;
            steps.late = late.map(|late| (late.clone(), handler.late.clone()));
            steps.carry = handler.carry.clone();
            steps.trace = handler.carry.is_some().then(|| input.trace.clone()).flatten();
            if let Some(way) = input.way.as_ref().filter(|_| hooked) {
                way.enter("guard");
                steps.way = Some(way.clone());
            }
            let steps = Bound::new(py, steps)?.into_any();
            let sink = match sink {
                Some(sink) => sink.into_any(),
                None => py.None().into_bound(py),
            };
            let scoped = self.event_loop.scoped.bind(py);
            return self.task(invoke::call(scoped, &[steps, sink], None)?);
        }
        let run = || {
            let made = make_now(py, &handler.makers, &self.values, input.caller.as_ref())?;
            let args = self.arguments(py, handler, input, &made)?;
            let result = invoke::call(handler.call.bind(py), &args, None)?;
            if let Some(sink) = sink {
                let pump = self.event_loop.pump.bind(py);
                return self.task(invoke::call(pump, &[result, sink.into_any()], None)?);
            }
            match operation.is_async {
                true => self.task(result),
                false => Ok(Started::Value(result)),
            }
        };
        // A task has a context of its own. What runs before it needs one too.
        match operation.is_async && handler.makers.is_empty() {
            true => run(),
            false => invoke::in_own_context(py, run),
        }
    }

    /// A real asyncio Task, so every asyncio library works. An eager start runs
    /// it at once. One that never waits never touches the loop.
    pub(super) fn task<'py>(&self, coroutine: Bound<'py, PyAny>) -> PyResult<Started<'py>> {
        let py = coroutine.py();
        let options = &self.event_loop;
        let task = invoke::call(
            options.task_type.bind(py),
            &[
                coroutine,
                options.event_loop.bind(py).clone(),
                PyBool::new(py, true).to_owned().into_any(),
            ],
            Some(options.task_options.bind(py)),
        )?;
        if task.call_method0(intern!(py, "done"))?.is_truthy()? {
            return task.call_method0(intern!(py, "result")).map(Started::Value);
        }
        Ok(Started::Task(task))
    }

    /// The arguments of the handler. One that a step makes later is None.
    fn arguments<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        input: &Input,
        made: &[Py<PyAny>],
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let caller = || {
            let caller = input.caller.as_ref().map(|caller| caller.bind(py).clone());
            caller.ok_or_else(|| PyRuntimeError::new_err("this route has no caller"))
        };
        let one = |source: &Source| match source {
            Source::Caller | Source::Injected(From::Caller) => caller(),
            Source::Path(at, arg) => arg.build(py, &input.path[*at]),
            Source::Query(at, arg) => arg.data(py, &input.args[*at]),
            Source::Body(builder) => match &input.data {
                Some(data) => builder.data(py, data),
                None => Err(PyRuntimeError::new_err("this route has no body")),
            },
            Source::CheckedBody(builder) => match &input.data {
                Some(data) => builder.checked_data(py, data),
                None => Err(PyRuntimeError::new_err("this route has no body")),
            },
            Source::Form(form) => match &input.form {
                Some(filled) => form_in_build::build(py, form, filled),
                None => Err(PyRuntimeError::new_err("this route has no form")),
            },
            Source::Request => match &input.raw {
                Some(raw) => super::raw_in::build(py, raw, &self.rules),
                None => Err(PyRuntimeError::new_err("this route has no request")),
            },
            Source::Session => match &input.session {
                Some(session) => Ok(session.bind(py).clone().into_any()),
                None => Err(PyRuntimeError::new_err("this route has no session")),
            },
            Source::CookieSession(at, shape) => {
                let Some(jar) = &input.jar else {
                    return Err(PyRuntimeError::new_err("this route has no cookies"));
                };
                let writable = !matches!(handler.operation.method.as_str(), "GET" | "QUERY");
                let made = CookieSession::new(shape.clone(), self.encoder.clone(), jar.clone(), *at, writable);
                Ok(Bound::new(py, made)?.into_any())
            }
            Source::LastEventId => {
                let value = input.last_event_id.as_deref().map(str::to_owned);
                Ok(Bound::new(py, LastEventId { value })?.into_any())
            }
            Source::Language(class) => {
                let tag = input.language.as_deref().ok_or_else(|| {
                    PyRuntimeError::new_err("this route has no configured language")
                })?;
                class.bind(py).call1((tag,))
            }
            Source::Client => {
                let ip = input.client.as_ref().map(ToString::to_string);
                Ok(Bound::new(py, ClientAddress { ip })?.into_any())
            }
            Source::Injected(From::App(at)) => Ok(self.values[*at as usize].bind(py).clone()),
            Source::Injected(From::Request(at)) => Ok(match made.get(*at as usize) {
                Some(value) => value.bind(py).clone(),
                None => py.None().into_bound(py),
            }),
        };
        handler.operation.sources.iter().map(one).collect()
    }
}

/// The headers and cookies that the route declares, as the handler gets them:
/// what a guard or an around may look at. None without any.
fn sent(py: Python<'_>, operation: &Operation, args: &[Bound<'_, PyAny>]) -> PyResult<Option<Py<PyTuple>>> {
    let (headers, cookies) = (PyDict::new(py), PyDict::new(py));
    for (source, value) in operation.sources.iter().zip(args) {
        let Source::Query(at, _) = source else { continue };
        let Some(param) = operation.query_params.get(*at) else { continue };
        match param.origin() {
            Origin::Header(_) => headers.set_item(param.name(), value)?,
            Origin::Cookie => cookies.set_item(param.name(), value)?,
            _ => {}
        }
    }
    if headers.is_empty() && cookies.is_empty() {
        return Ok(None);
    }
    let view = py.import("types")?.getattr("MappingProxyType")?;
    let views = [view.call1((headers,))?, view.call1((cookies,))?];
    Ok(Some(PyTuple::new(py, views)?.unbind()))
}

/// Called when a handler that had to wait has ended.
#[pyclass(frozen)]
struct Done {
    server: Py<Server>,
    id: u64,
}

#[pymethods]
impl Done {
    fn __call__(&self, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let server = self.server.get();
        server.check_owner()?;
        let _current = tag::resumed(task.py());
        server.finished_task(self.id, task)
    }
}
