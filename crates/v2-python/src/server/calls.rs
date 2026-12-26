//! Starts the handler of a request.

use std::sync::Arc;
use std::thread;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_core::Error;
use v2_core::pulse::SpanKind;

use super::again::{Again, Done, Input};
use super::output::{Loop, Output, Started, Waiting, Who};
use super::specs::Source;
use super::{Handler, Server, not_started};
use crate::inbox::{Answer, Job};
use crate::pipe::Sink;
use crate::pulse::Trace;
use crate::reply;

impl Server {
    pub(super) fn check_owner(&self) -> PyResult<()> {
        if self.owner == thread::current().id() {
            Ok(())
        } else {
            Err(PyRuntimeError::new_err(
                "the server must run on its owning thread",
            ))
        }
    }

    pub(super) fn event_loop(&self) -> PyResult<Arc<Loop>> {
        self.event_loop
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(not_started)
    }

    pub(super) fn caller<'py>(
        &self,
        py: Python<'py>,
        input: &Input,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        if let Some(access) = &input.access {
            let fixed = input.caller.and_then(|at| self.people.get(at));
            let (tenant, user) = match (&input.identity, fixed) {
                (Some(identity), _) => (&identity.tenant, &identity.user_id),
                (None, Some((tenant, user))) => (tenant, user),
                (None, None) => return Err(PyRuntimeError::new_err("roles without a caller")),
            };
            let caller_type = self
                .caller_type
                .as_ref()
                .expect("roles need the Caller class");
            let names = access.permissions.iter().map(|name| &**name);
            let all = PyTuple::new(py, names)?;
            // A capped caller keeps the names of its token, to look up roles again.
            let capped = input.identity.as_ref().filter(|id| id.cap.is_some());
            let claimed = match capped {
                Some(identity) => PyTuple::new(py, &identity.permissions)?,
                None => all.get_slice(0, access.claimed),
            };
            let values = (tenant, user, all, claimed, capped.is_some());
            return caller_type
                .bind(py)
                .call_method1(intern!(py, "_with_roles"), values)
                .map(Some);
        }
        if let Some(identity) = &input.identity {
            let caller_type = self
                .caller_type
                .as_ref()
                .expect("OIDC needs the Caller class");
            return caller_type
                .bind(py)
                .call1((
                    identity.tenant.as_str(),
                    identity.user_id.as_str(),
                    PyTuple::new(py, &identity.permissions)?,
                ))
                .map(Some);
        }
        Ok(input
            .caller
            .and_then(|at| self.callers.get(at))
            .map(|caller| caller.bind(py).clone()))
    }

    pub(super) fn begin(slf: &Bound<'_, Self>, this: &Self, job: Job) -> PyResult<()> {
        let py = slf.py();
        if job.reply.is_closed() {
            return Ok(());
        }
        if !job.essential && job.since.elapsed() > this.max_wait {
            // Under overload it is better to answer some requests in time than
            // all of them too late.
            let _ = job.reply.send(Answer::Full(Error::Busy.into()));
            return Ok(());
        }
        let handler = &this.handlers[job.handler];
        let (id, at) = (job.id, job.handler);
        let trace = job.trace;
        let output = if handler.streams {
            let event_loop = this.event_loop()?;
            let event_loop = event_loop.event_loop.clone_ref(py);
            let sink = Sink::new(
                this.encoder.clone(),
                event_loop,
                job.events,
                job.reply,
                trace.clone(),
            );
            Output::Stream(Py::new(py, sink)?)
        } else {
            Output::Once(job.reply)
        };
        let input = Input {
            caller: job.caller,
            identity: job.identity,
            access: job.access,
            path: job.path,
            args: job.args,
            data: job.data,
            sink: output.clone_sink(py),
            request: job.request,
            client: job.client,
            key: job.key,
        };
        let started = this.with_trace(py, trace.as_ref(), || {
            if handler.fresh {
                let again = Again {
                    server: slf.clone().unbind(),
                    handler: at,
                    input,
                    trace: trace.clone(),
                };
                let again = Bound::new(py, again)?.into_any();
                this.launch(py, handler, vec![again])
            } else {
                this.call(py, handler, &input, trace.as_ref())
            }
        });
        match started {
            Err(e) => this.end(
                py,
                slf,
                Who { id, handler: at },
                Err(e),
                output,
                trace.as_ref(),
            ),
            Ok(Started::Value(value)) => this.end(
                py,
                slf,
                Who { id, handler: at },
                Ok(value),
                output,
                trace.as_ref(),
            ),
            Ok(Started::Task(task)) => {
                this.waiting.lock().unwrap().insert(
                    id,
                    Waiting {
                        task: task.clone().unbind(),
                        handler: at,
                        output,
                        trace,
                    },
                );
                let done = Done {
                    server: slf.clone().unbind(),
                    id,
                };
                task.call_method1(intern!(py, "add_done_callback"), (done,))?;
                Ok(())
            }
        }
    }

    fn with_trace<'py>(
        &self,
        py: Python<'py>,
        trace: Option<&Trace>,
        invoke: impl FnOnce() -> PyResult<Started<'py>>,
    ) -> PyResult<Started<'py>> {
        let (Some(trace), Some(context)) = (trace, self.trace_context.as_ref()) else {
            return invoke();
        };
        let context = context.bind(py);
        let value = Bound::new(py, trace.clone())?;
        let token = context.call_method1(intern!(py, "set"), (value,))?;
        let result = invoke();
        context.call_method1(intern!(py, "reset"), (token,))?;
        result
    }

    /// Runs the handler until it returns or has to wait.
    fn call<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        job: &Input,
        trace: Option<&Trace>,
    ) -> PyResult<Started<'py>> {
        let args = self.args(py, &handler.args, job, trace)?;
        self.launch(py, handler, args)
    }

    /// The arguments of a call, made from the request.
    pub(super) fn args<'py>(
        &self,
        py: Python<'py>,
        sources: &[Source],
        job: &Input,
        trace: Option<&Trace>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let _span = trace.map(|trace| trace.step(SpanKind::Validation));
        sources
            .iter()
            .map(|source| match source {
                Source::Caller => self
                    .caller(py, job)?
                    .ok_or_else(|| PyRuntimeError::new_err("this route has no caller")),
                Source::Path(at, arg) => arg.build(py, &job.path[*at]),
                Source::Query(at, arg) => arg.build(py, &job.args[*at]),
                Source::Body(builder) => match &job.data {
                    Some(data) => builder.data(py, data),
                    None => Err(PyRuntimeError::new_err("this route has no body")),
                },
                Source::Client(class) => {
                    let ip = job.client.as_ref().map(|ip| ip.to_string());
                    class.bind(py).call1((ip,))
                }
                Source::Request => match &job.request {
                    Some(raw) => reply::request_parts(py, raw),
                    None => Err(PyRuntimeError::new_err("this route has no request")),
                },
            })
            .chain(
                job.sink
                    .iter()
                    .map(|sink| Ok(sink.bind(py).as_any().clone())),
            )
            .collect()
    }

    fn launch<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        args: Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Started<'py>> {
        let event_loop = self.event_loop()?;
        let function = handler.call.bind(py);
        if !handler.is_async {
            // A context of its own, as a Task has. Without it a context
            // variable set here would be visible to later requests.
            let context = event_loop.copy_context.bind(py).call0()?;
            let args = std::iter::once(function.clone()).chain(args);
            let args = PyTuple::new(py, args.collect::<Vec<_>>())?;
            return context
                .call_method1(intern!(py, "run"), args)
                .map(Started::Value);
        }
        let value = function.call1(PyTuple::new(py, args)?)?;
        // A real asyncio Task, so every asyncio library works. An eager start
        // runs it at once. One that never waits never touches the loop.
        let task = event_loop
            .task_type
            .bind(py)
            .call((value,), Some(event_loop.task_options.bind(py)))?;
        if task.call_method0(intern!(py, "done"))?.is_truthy()? {
            return task.call_method0(intern!(py, "result")).map(Started::Value);
        }
        Ok(Started::Task(task))
    }
}
