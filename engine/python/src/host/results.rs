//! Ends a call: its answer or stream, and its errors.

use http::StatusCode;
use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTypeMethods;
use tokio::sync::oneshot;
use v2_core::error::error_response;
use v2_core::{Error, Response};
use v2_security::Verified;

use super::once::Stored;
use super::server::{Handler, Output, Server};
use crate::bridge::inbox::Answer;

impl Server {
    /// A task that had to wait has ended.
    pub(super) fn finished_task(&self, id: u64, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = task.py();
        // Not locked while Python runs.
        let waiting = self.waiting().remove(&id);
        let Some(waiting) = waiting else {
            return Ok(());
        };
        let result = task.call_method0(intern!(py, "result"));
        let handler = &self.handlers[waiting.handler];
        self.end(py, handler, result, waiting.output, waiting.who.as_ref())
    }

    /// The body of the answer. One of `once` is encoded already.
    fn answer_of(&self, handler: &Handler, value: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
        match value.cast::<Stored>() {
            Ok(stored) => Ok(stored.get().body.to_vec()),
            Err(_) => match &handler.operation.promise {
                Some(promise) => self.encoder.encode_promised(value, promise),
                None => self.encoder.encode(value),
            },
        }
    }

    pub(super) fn end(
        &self,
        py: Python<'_>,
        handler: &Handler,
        result: PyResult<Bound<'_, PyAny>>,
        output: Output,
        // Kept only for a route with `@on_success`.
        who: Option<&Verified>,
    ) -> PyResult<()> {
        match (result, output) {
            (Ok(value), Output::Once(reply)) => match self.answer_of(handler, &value) {
                Ok(json) => {
                    // Fails when the client has left in the meantime.
                    let _ = reply.send(Answer::Full(Response::json(json)));
                    if handler.after.is_empty() {
                        return Ok(());
                    }
                    // A repeated `once=True` request ran nothing, so none hears of it.
                    match value.cast::<Stored>() {
                        Err(_) => self.succeed(py, handler, &value, who),
                        Ok(stored) => match &stored.get().first {
                            Some(first) => self.succeed(py, handler, first.bind(py), who),
                            None => Ok(()),
                        },
                    }
                }
                Err(error) => self.fail(py, handler, error, reply),
            },
            (Err(error), Output::Once(reply)) => self.fail(py, handler, error, reply),
            (Ok(_), Output::Stream(sink)) => {
                sink.get().finish();
                Ok(())
            }
            (Err(error), Output::Stream(sink)) => {
                let sink = sink.get();
                // Before the first item a failure is an ordinary answer.
                if let Some(reply) = sink.unopened() {
                    return self.fail(py, handler, error, reply);
                }
                sink.break_off();
                if self.is_cancelled(py, &error) {
                    return Ok(());
                }
                self.report(py, &handler.operation.name, error)
            }
        }
    }

    fn fail(
        &self,
        py: Python<'_>,
        handler: &Handler,
        error: PyErr,
        reply: oneshot::Sender<Answer>,
    ) -> PyResult<()> {
        if reply.is_closed() && self.is_cancelled(py, &error) {
            // The client left, so the cancelled task is the expected end.
            return Ok(());
        }
        if error.is_instance(py, self.event_loop.public_error.bind(py)) {
            self.say_unnamed(py, handler, &error);
            // A broken status or code must not leave the client without an answer.
            let response = public(&error, py);
            let (response, broken) = match response {
                Ok(response) => (response, None),
                Err(broken) => (Error::Internal.into(), Some(broken)),
            };
            let _ = reply.send(Answer::Full(response));
            let name = &handler.operation.name;
            return broken.map_or(Ok(()), |broken| self.report(py, name, broken));
        }
        let _ = reply.send(Answer::Full(Error::Internal.into()));
        self.report(py, &handler.operation.name, error)
    }

    /// In dev: an own error class that the route raises without naming it in
    /// `errors=` is said once, so the description of the API stays whole.
    fn say_unnamed(&self, py: Python<'_>, handler: &Handler, error: &PyErr) {
        let operation = &handler.operation;
        let Some(said) = &operation.unnamed else { return };
        let value = error.value(py);
        if operation.answers.as_ref().is_some_and(|answers| answers.names(value)) {
            return;
        }
        let class = error.get_type(py);
        // The engine's own classes, also those of its modules, are not the app's.
        let own = |module: Bound<'_, pyo3::types::PyString>| {
            let module = module.to_string_lossy();
            module == "vector2" || module.starts_with("vector2.")
        };
        if class.module().is_ok_and(own) {
            return;
        }
        let address = class.as_ptr() as usize;
        let mut said = said.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if said.contains(&address) {
            return;
        }
        said.push(address);
        drop(said);
        let name = class.name().map_or_else(|_| "an error".into(), |name| name.to_string());
        let text = format!("{} raises {name}, which errors= does not name. Add it: errors=[{name}].", operation.name);
        let log = py.import("logging").and_then(|logging| logging.call_method1("getLogger", ("vector2",)));
        // A log that fails must not change the answer.
        let _ = log.and_then(|log| log.call_method1("warning", (text,)));
    }

    pub(super) fn is_cancelled(&self, py: Python<'_>, error: &PyErr) -> bool {
        error.is_instance(py, self.event_loop.cancelled.bind(py))
    }

    /// Something for the log, not for the client.
    pub(super) fn report(&self, py: Python<'_>, name: &str, error: PyErr) -> PyResult<()> {
        if error.is_instance_of::<PyKeyboardInterrupt>(py)
            || error.is_instance_of::<PySystemExit>(py)
        {
            return Err(error);
        }
        self.event_loop
            .failed
            .call1(py, (name, error.into_value(py)))?;
        Ok(())
    }

    /// The client left or the deadline passed.
    pub(super) fn cancel(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        // Not locked while Python runs.
        let task = self.waiting().get(&id).map(|one| one.task.clone_ref(py));
        if let Some(task) = task {
            task.call_method0(py, intern!(py, "cancel"))?;
        }
        Ok(())
    }

    pub(super) fn has_room(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        // Not locked while Python runs.
        let (sink, session) = match self.waiting().get(&id) {
            Some(one) => {
                let sink = match &one.output {
                    Output::Stream(sink) => Some(sink.clone_ref(py)),
                    Output::Once(_) => None,
                };
                (sink, one.session.as_ref().map(|session| session.clone_ref(py)))
            }
            None => return Ok(()),
        };
        if let Some(session) = session {
            return session.get().woke(py);
        }
        sink.map_or(Ok(()), |sink| sink.get().has_room(py))
    }
}

/// The answer that a `VectorError` describes.
pub(super) fn public(error: &PyErr, py: Python<'_>) -> PyResult<Response> {
    let value = error.value(py);
    let status: u16 = value.getattr(intern!(py, "status"))?.extract()?;
    let code: String = value.getattr(intern!(py, "code"))?.extract()?;
    let status = StatusCode::from_u16(status).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let message = value.str()?;
    Ok(error_response(
        status,
        &code,
        &message.to_string_lossy(),
        &[],
    ))
}
