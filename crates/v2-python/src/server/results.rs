//! Ends a call: its answer or stream, its errors, and what else the engine
//! reports.

use http::StatusCode;
use pyo3::exceptions::{PyKeyboardInterrupt, PyRuntimeError, PySystemExit, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use tokio::sync::oneshot;
use v2_core::error::error_response;
use v2_core::pulse::SpanKind;
use v2_core::{Error, Response};

use super::again::Done;
use super::output::{Output, Waiting, Who};
use super::{Handler, Server};
use crate::inbox::Answer;
use crate::pipe::Sink;
use crate::pulse::Trace;
use crate::reply;

impl Server {
    /// A task that had to wait has ended.
    pub(super) fn finished(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        id: u64,
        task: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let Some(waiting) = self.waiting.lock().unwrap().remove(&id) else {
            return Ok(());
        };
        let who = Who {
            id,
            handler: waiting.handler,
        };
        let result = task.call_method0(intern!(py, "result"));
        self.end(
            py,
            server,
            who,
            result,
            waiting.output,
            waiting.trace.as_ref(),
        )
    }

    pub(super) fn end(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        result: PyResult<Bound<'_, PyAny>>,
        output: Output,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let handler = &self.handlers[who.handler];
        match (result, output) {
            (Ok(value), Output::Once(reply)) => self.succeed(py, server, who, &value, reply, trace),
            (Err(e), Output::Once(reply)) => self.fail(py, handler, e, reply),
            (Ok(_), Output::Stream(sink)) => {
                sink.borrow(py).finish();
                Ok(())
            }
            (Err(e), Output::Stream(sink)) => {
                let sink = sink.borrow(py);
                // Before the first item a failure is an ordinary answer.
                if let Some(reply) = sink.unopened() {
                    return self.fail(py, handler, e, reply);
                }
                sink.break_off();
                if e.is_instance(py, &cancelled_error(py)?) {
                    return Ok(());
                }
                self.report(py, handler, e)
            }
        }
    }

    fn succeed(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        value: &Bound<'_, PyAny>,
        reply: oneshot::Sender<Answer>,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let handler = &self.handlers[who.handler];
        let result = {
            let _span = trace.map(|trace| trace.step(SpanKind::Serialization));
            // Only an operation that may return a `Reply` checks for one.
            let typed = match &handler.reply_type {
                Some(class) => value.is_instance(class.bind(py))?,
                None => false,
            };
            if typed {
                reply::response(py, &self.encoder, value)
            } else {
                self.encoder
                    .encode(value)
                    .map(|json| reply::Built::Full(Response::json(json)))
            }
        };
        match result {
            Ok(reply::Built::Full(response)) => {
                // Fails when the client has left in the meantime.
                let _ = reply.send(Answer::Full(response));
                Ok(())
            }
            Ok(reply::Built::Stream(head, body)) => {
                self.stream(py, server, who, (head, body), reply, trace)
            }
            Err(e) => self.fail(py, handler, e, reply),
        }
    }

    /// A `Reply` whose body is an async iterable. Its bytes go to a sink, which
    /// a task pumps. The task is waited for like a handler's task, so a client
    /// that leaves cancels it, and the producer's `finally` runs.
    fn stream(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        (head, body): (Response, Py<PyAny>),
        reply: oneshot::Sender<Answer>,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let event_loop = self.event_loop()?;
        let sink = Sink::new(
            self.encoder.clone(),
            event_loop.event_loop.clone_ref(py),
            false,
            reply,
            trace.cloned(),
        )
        .raw(head);
        let sink = Py::new(py, sink)?;
        let pump = py
            .import(intern!(py, "vector2.core.reply"))?
            .getattr(intern!(py, "pump"))?
            .call1((body, sink.clone_ref(py)))?;
        let task = event_loop
            .event_loop
            .bind(py)
            .call_method1(intern!(py, "create_task"), (pump,))?;
        let done = Done {
            server: server.clone().unbind(),
            id: who.id,
        };
        task.call_method1(intern!(py, "add_done_callback"), (done,))?;
        self.waiting.lock().unwrap().insert(
            who.id,
            Waiting {
                task: task.unbind(),
                handler: who.handler,
                output: Output::Stream(sink),
                trace: trace.cloned(),
            },
        );
        Ok(())
    }

    fn fail(
        &self,
        py: Python<'_>,
        handler: &Handler,
        error: PyErr,
        reply: oneshot::Sender<Answer>,
    ) -> PyResult<()> {
        if reply.is_closed() && error.is_instance(py, &cancelled_error(py)?) {
            // The client left, so the cancelled task is the expected end.
            return Ok(());
        }
        if error.is_instance(py, self.public_error.bind(py)) {
            let value = error.value(py);
            let status: u16 = value.getattr(intern!(py, "status"))?.extract()?;
            let code: String = value.getattr(intern!(py, "code"))?.extract()?;
            let status =
                StatusCode::from_u16(status).map_err(|e| PyValueError::new_err(e.to_string()))?;
            let message = value.str()?;
            let response = error_response(status, &code, &message.to_string_lossy(), &[]);
            let _ = reply.send(Answer::Full(response));
            return Ok(());
        }
        let _ = reply.send(Answer::Full(Error::Internal.into()));
        self.report(py, handler, error)
    }

    /// Something for the log, not for the client.
    fn report(&self, py: Python<'_>, handler: &Handler, error: PyErr) -> PyResult<()> {
        if error.is_instance_of::<PyKeyboardInterrupt>(py)
            || error.is_instance_of::<PySystemExit>(py)
        {
            return Err(error);
        }
        self.on_error
            .call1(py, (handler.name.as_str(), error.into_value(py)))?;
        Ok(())
    }

    pub(super) fn cancel(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        // Not borrowed during the call, because it can run Python code.
        let task = self
            .waiting
            .lock()
            .unwrap()
            .get(&id)
            .map(|waiting| waiting.task.clone_ref(py));
        if let Some(task) = task {
            task.call_method0(py, intern!(py, "cancel"))?;
        }
        Ok(())
    }

    pub(super) fn has_room(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        let waiting = self.waiting.lock().unwrap();
        let sink = waiting.get(&id).and_then(|w| w.output.clone_sink(py));
        drop(waiting);
        sink.map_or(Ok(()), |sink| sink.borrow(py).has_room(py))
    }

    /// Something in the engine went wrong, and the client got a 500 or 503.
    /// A row route wrote its table. Its `call` clears the cache of the
    /// table; a failure there goes to the log, as one of a handler.
    pub(super) fn changed(&self, py: Python<'_>, handler: usize) -> PyResult<()> {
        let handler = &self.handlers[handler];
        match handler.call.call0(py) {
            Ok(_) => Ok(()),
            Err(error) => self.report(py, handler, error),
        }
    }

    pub(super) fn failed(&self, py: Python<'_>, handler: usize, reason: String) -> PyResult<()> {
        let error = PyRuntimeError::new_err(reason);
        self.on_error.call1(
            py,
            (self.handlers[handler].name.as_str(), error.into_value(py)),
        )?;
        Ok(())
    }

    pub(super) fn stopped(&self, py: Python<'_>, cut_off: usize) -> PyResult<()> {
        let on_stopped = self.on_stopped.lock().unwrap().take();
        if let Some(on_stopped) = on_stopped {
            on_stopped.call1(py, (cut_off,))?;
        }
        Ok(())
    }
}

fn cancelled_error(py: Python<'_>) -> PyResult<Bound<'_, PyAny>> {
    py.import(intern!(py, "asyncio"))?
        .getattr(intern!(py, "CancelledError"))
}
