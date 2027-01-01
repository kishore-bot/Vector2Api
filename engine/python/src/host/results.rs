//! Ends a call: its answer or stream, and its errors.

use http::header::{RETRY_AFTER, WWW_AUTHENTICATE};
use http::{HeaderName, HeaderValue, StatusCode};
use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit, PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTypeMethods;
use tokio::sync::oneshot;
use v2_core::error::{detailed_response, fault_response};
use v2_schema::{Fault, MAX_PROBLEMS, Place, Problem};
use v2_core::Response;
use v2_runtime::Jar;
use v2_security::Verified;

use crate::bridge::cookie_session::CookieSession;
use crate::bridge::encode::Encoder;
use crate::declare::check_header;
use super::server::By;
use super::faults;
use super::once::Stored;
use super::out;
use super::named;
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
        let by = (waiting.who.as_ref(), waiting.depth);
        self.end(py, handler, result, waiting.output, by, waiting.jar.as_deref())
    }

    /// The answer. One of `once` is encoded already.
    fn answer_of(
        &self,
        handler: &Handler,
        value: &Bound<'_, PyAny>,
        who: Option<&Verified>,
    ) -> PyResult<Answer> {
        if let Ok(stored) = value.cast::<Stored>() {
            return Ok(Answer::Full(stored.get().answer()));
        }
        let promise = handler.operation.promise.as_deref();
        if let Some(spec) = &handler.operation.out
            && let Some(answer) = out::answer(spec, &self.rules, &self.encoder, promise, who, value)?
        {
            return Ok(answer);
        }
        let json = match promise {
            Some(promise) => self.encoder.encode_promised(value, promise),
            None => self.encoder.encode(value),
        }?;
        Ok(Answer::Full(Response::json(json)))
    }

    pub(super) fn end(
        &self,
        py: Python<'_>,
        handler: &Handler,
        result: PyResult<Bound<'_, PyAny>>,
        output: Output,
        // Who asked, kept only for a route with `@on_error` or `@on_success`.
        by: By<'_>,
        jar: Option<&Jar>,
    ) -> PyResult<()> {
        // A failure writes no cookie, also not the answer of an `@on_error` method.
        if result.is_err()
            && let Some(jar) = jar
        {
            jar.end(false);
        }
        match (result, output) {
            (Ok(value), Output::Once(reply)) => match self.answer_of(handler, &value, by.0) {
                Ok(answer) => {
                    // After the commit: what the method saved goes out with the answer.
                    if let Some(jar) = jar {
                        jar.end(true);
                    }
                    // Fails when the client has left in the meantime.
                    let _ = reply.send(answer);
                    if handler.after.is_empty() {
                        return Ok(());
                    }
                    // A repeated `once=True` request ran nothing, so none hears of it.
                    match value.cast::<Stored>() {
                        Err(_) => self.succeed(py, handler, &out::heard(handler, value)?, by),
                        Ok(stored) => match &stored.get().first {
                            Some(first) => self.succeed(py, handler, first.bind(py), by),
                            None => Ok(()),
                        },
                    }
                }
                Err(error) => {
                    if let Some(jar) = jar {
                        jar.end(false);
                    }
                    self.fail(py, handler, given_back(&value, error), reply, by)
                }
            },
            (Err(error), Output::Once(reply)) => self.fail(py, handler, error, reply, by),
            (Ok(_), Output::Stream(sink)) => {
                sink.get().finish();
                Ok(())
            }
            (Err(error), Output::Stream(sink)) => {
                let sink = sink.get();
                // Before the first item a failure is an ordinary answer.
                if let Some(reply) = sink.unopened() {
                    return self.fail(py, handler, error, reply, by);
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
        by: By<'_>,
    ) -> PyResult<()> {
        if reply.is_closed() && self.is_cancelled(py, &error) {
            // The client left, so the cancelled task is the expected end.
            return Ok(());
        }
        // Before any method or answer reads `fields`. A fault of this is a 500 of
        // its own error, so it is only logged.
        if error.is_instance(py, self.event_loop.public_error.bind(py))
            && let Err(broken) = named::rename(&handler.operation, &error, py)
        {
            self.report(py, &handler.operation.name, broken)?;
        }
        let Some((error, reply)) = self.catch(py, handler, error, reply, by)? else {
            return Ok(());
        };
        if error.is_instance(py, self.event_loop.public_error.bind(py)) {
            self.say_unnamed(py, handler, &error);
            // A broken status or code must not leave the client without an answer.
            let response = public(&error, py, &self.encoder);
            let (response, broken) = match response {
                Ok(response) => (response, None),
                Err(broken) => {
                    let (id, response) = fault_response();
                    (response, Some((id, broken)))
                }
            };
            let _ = reply.send(Answer::Full(response));
            let name = &handler.operation.name;
            return broken.map_or(Ok(()), |(id, broken)| self.report_as(py, name, Some(&id), broken));
        }
        let (id, response) = fault_response();
        let _ = reply.send(Answer::Full(response));
        self.report_as(py, &handler.operation.name, Some(&id), error)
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
        self.report_as(py, name, None, error)
    }

    /// [`Self::report`] with the id of the request that got a 500.
    fn report_as(&self, py: Python<'_>, name: &str, id: Option<&str>, error: PyErr) -> PyResult<()> {
        if error.is_instance_of::<PyKeyboardInterrupt>(py)
            || error.is_instance_of::<PySystemExit>(py)
        {
            return Err(error);
        }
        faults::of_error(py, &error);
        self.event_loop
            .failed
            .call1(py, (name, error.into_value(py), id))?;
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

/// Why a value is no answer. A `CookieSession` that came back is said as what it
/// is: the words of the encoder would be about its missing fields.
fn given_back(value: &Bound<'_, PyAny>, error: PyErr) -> PyErr {
    if value.cast::<CookieSession>().is_err() {
        return error;
    }
    PyTypeError::new_err(
        "the method returned its CookieSession, which is what keeps the data, not an answer. Call .save(...) or \
         .clear() on it, and return what the method is declared to return, such as its .data or None",
    )
}

/// The answer that a `VectorError` describes, with its `fields`, `details` and
/// headers.
pub(super) fn public(error: &PyErr, py: Python<'_>, encoder: &Encoder) -> PyResult<Response> {
    let value = error.value(py);
    let status: u16 = value.getattr(intern!(py, "status"))?.extract()?;
    let code: String = value.getattr(intern!(py, "code"))?.extract()?;
    let status = StatusCode::from_u16(status).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let message = value.str()?;
    // The statuses of a wrong value, a link to nothing and a clash.
    let fields = match value.getattr_opt(intern!(py, "fields"))? {
        Some(found) if matches!(status.as_u16(), 404 | 409 | 422) => problems(&found)?,
        _ => Vec::new(),
    };
    let details = value.getattr(intern!(py, "details"))?;
    let details = match details.is_none() {
        true => None,
        false => Some(encoder.encode(&details)?),
    };
    let mut response = detailed_response(
        status,
        &code,
        &message.to_string_lossy(),
        &fields,
        details.as_deref(),
    );
    let headers = value.getattr(intern!(py, "headers"))?;
    if !headers.is_none() {
        for pair in headers.call_method0(intern!(py, "items"))?.try_iter()? {
            // Checked by `VectorError`; a wrong one is still never sent.
            let (name, value): (String, String) = pair?.extract()?;
            // Again: the dict may have changed since the error was made.
            check_header(&name, &value)?;
            let wrong = |_| PyValueError::new_err(format!("the header {name:?} cannot be sent"));
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| wrong(e.to_string()))?;
            let value = HeaderValue::from_str(&value).map_err(|e| wrong(e.to_string()))?;
            if name == RETRY_AFTER || name == WWW_AUTHENTICATE {
                // The error knows better than the default of a 503 or a 401.
                response.headers.retain(|(one, _)| *one != name);
            }
            response = response.header(name, value);
        }
    }
    Ok(response)
}

/// The `fields` that a handler gave to `Invalid`.
fn problems(fields: &Bound<'_, PyAny>) -> PyResult<Vec<Problem>> {
    let py = fields.py();
    fields
        .try_iter()?
        // Only a `Problem` with a place. Without one it is a field of a model that
        // no route has named; anything else is an attribute of the app's own.
        .filter(|one| {
            let place = one.as_ref().ok().and_then(|one| one.getattr(intern!(py, "place")).ok());
            one.is_err() || place.is_some_and(|place| place.extract::<&str>().is_ok_and(|place| !place.is_empty()))
        })
        .take(MAX_PROBLEMS)
        .map(|one| {
            let one = one?;
            let text = |name| one.getattr(name)?.extract::<String>();
            let place = match &*text("place")? {
                "path" => Place::Path,
                "query" => Place::Query,
                "header" => Place::Header,
                "cookie" => Place::Cookie,
                "form" => Place::Form,
                _ => Place::Body,
            };
            let limit = one.getattr(intern!(py, "limit"))?;
            let number = |limit: &Bound<'_, PyAny>| -> PyResult<Box<str>> {
                let number: f64 = limit.extract()?;
                match number.is_finite() {
                    true => Ok(number.to_string().into()),
                    false => Err(PyValueError::new_err("a limit is a finite number")),
                }
            };
            let fault = Fault {
                rule: text("rule")?.into(),
                limit: (!limit.is_none()).then(|| number(&limit)).transpose()?,
                message: text("message")?,
            };
            Ok(Problem::new(place, text("field")?, fault))
        })
        .collect()
}
