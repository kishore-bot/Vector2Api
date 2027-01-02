//! What `Session[In, Out]` is in the app: the handler's side of one live
//! session. The queue and the frames are the network's; here messages become
//! objects, and objects become messages.

use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use pyo3::exceptions::{PyRuntimeError, PyStopAsyncIteration, PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyType};
use v2_runtime::{Frame, Incoming, Received, Sent, SessionLink};

use super::encode::Encoder;
use crate::declare::SessionShape;
use crate::flows;

#[pyclass(frozen, module = "vector2")]
pub(crate) struct Session {
    link: Arc<SessionLink>,
    shape: Arc<SessionShape>,
    encoder: Arc<Encoder>,
    event_loop: Py<PyAny>,
    /// The futures that wait for a message or for room.
    waiting: Mutex<Vec<Py<PyAny>>>,
    /// The seconds that `send` waits for a slow client.
    patience: f64,
}

impl Session {
    pub(crate) fn new(
        link: Arc<SessionLink>,
        shape: Arc<SessionShape>,
        encoder: Arc<Encoder>,
        event_loop: Py<PyAny>,
        patience: f64,
    ) -> Self {
        Self { link, shape, encoder, event_loop, waiting: Mutex::default(), patience }
    }

    /// Something changed: every waiting read and send looks again.
    pub(crate) fn woke(&self, py: Python<'_>) -> PyResult<()> {
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap_or_else(PoisonError::into_inner));
        for future in waiting {
            if !future.call_method0(py, intern!(py, "done"))?.is_truthy(py)? {
                future.call_method1(py, intern!(py, "set_result"), (py.None(),))?;
            }
        }
        Ok(())
    }

    fn wait(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let future = self.event_loop.call_method0(py, intern!(py, "create_future"))?;
        let open = || self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        // Out of the lock while Python is asked: nothing of it may come back here under it.
        let mut waiting = std::mem::take(&mut *open());
        // Reads that were cancelled leave nothing behind.
        waiting.retain(|one| {
            !one.call_method0(py, intern!(py, "done"))
                .and_then(|done| done.is_truthy(py))
                .unwrap_or(true)
        });
        waiting.push(future.clone_ref(py));
        open().append(&mut waiting);
        Ok(future)
    }

    fn closed(py: Python<'_>, why: &str) -> PyErr {
        let raise = || {
            let error = py.import("vector2.errors")?.getattr("SessionClosed")?.call1((why,))?;
            PyResult::Ok(PyErr::from_value(error))
        };
        raise().unwrap_or_else(|error| error)
    }
}

#[pymethods]
impl Session {
    #[classmethod]
    fn __class_getitem__<'py>(
        cls: &Bound<'py, PyType>,
        item: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let types = cls.py().import("types")?;
        types.getattr("GenericAlias")?.call1((cls, item))
    }

    fn __aiter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __anext__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        let glue = slf.py().import(intern!(slf.py(), "vector2._session"))?;
        glue.call_method1(intern!(slf.py(), "next_message"), (slf,))
    }

    fn send<'py>(
        slf: &Bound<'py, Self>,
        item: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let glue = slf.py().import(intern!(slf.py(), "vector2._session"))?;
        glue.call_method1(intern!(slf.py(), "send"), (slf, item))
    }

    /// `(True, message)`, or `(False, a future to wait for)`.
    fn _take<'py>(&self, py: Python<'py>) -> PyResult<(bool, Bound<'py, PyAny>)> {
        match self.link.receive() {
            Received::Message(Incoming::Bytes(bytes) | Incoming::Text(bytes)) => {
                Ok((true, PyBytes::new(py, &bytes).into_any()))
            }
            Received::Message(Incoming::Data(data)) => {
                let Some(builder) = &self.shape.builder else {
                    return Err(PyRuntimeError::new_err("this session takes bytes"));
                };
                Ok((true, builder.data(py, &data)?))
            }
            Received::Closed => Err(PyStopAsyncIteration::new_err(())),
            Received::Wait => Ok((false, self.wait(py)?.into_bound(py))),
        }
    }

    /// One message, checked and encoded, for `_push`.
    fn _encode<'py>(&self, item: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
        let py = item.py();
        if self.shape.binary {
            let Ok(bytes) = item.cast::<PyBytes>() else {
                return Err(PyTypeError::new_err("this session sends bytes"));
            };
            return Ok(bytes.clone());
        }
        let out = self.encoder.encode_as(item, self.shape.promise.as_ref())?;
        Ok(PyBytes::new(py, &out))
    }

    /// None: queued. Else a future to wait for before the next try.
    fn _push(&self, data: &Bound<'_, PyBytes>) -> PyResult<Option<Py<PyAny>>> {
        let py = data.py();
        let body = Bytes::copy_from_slice(data.as_bytes());
        let frame = match self.shape.binary {
            true => Frame::Binary(body),
            false => Frame::Text(body),
        };
        match self.link.send(frame) {
            Sent::Queued => Ok(None),
            Sent::Full => self.wait(py).map(Some),
            Sent::Closed => Err(Self::closed(py, "the session is closed")),
            Sent::TooLarge => {
                let error = py.import("vector2.errors")?.getattr("TooLarge")?.call1((
                    "the message is larger than [limits] session_send_bytes. Send smaller \
                     messages or raise the limit.",
                ))?;
                Err(PyErr::from_value(error))
            }
        }
    }

    #[getter]
    fn _patience(&self) -> f64 {
        self.patience
    }

    /// The client did not make room in time.
    fn _slow(&self, py: Python<'_>) -> PyResult<()> {
        self.link.close(1013);
        Err(Self::closed(py, "the client is too slow, so the session ends"))
    }

    #[pyo3(signature = (code = 1000))]
    fn close(&self, code: u16) -> PyResult<()> {
        if code != 1000 && !(3000..=4999).contains(&code) {
            return Err(PyValueError::new_err("close a session with 1000 or a code of 3000 to 4999"));
        }
        self.link.close(code);
        Ok(())
    }

    fn follow(&self, flow: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = flow.py();
        if self.shape.binary {
            return Err(PyTypeError::new_err("a session that sends bytes cannot follow a flow"));
        }
        if self.link.is_closed() {
            return Err(Self::closed(py, "the session is closed"));
        }
        let taken = flows::take(flow, None, self.shape.promise.as_ref())?;
        if !self.link.follow(flows::parts(taken)) {
            return Err(PyRuntimeError::new_err("a session follows one flow"));
        }
        Ok(())
    }
}
