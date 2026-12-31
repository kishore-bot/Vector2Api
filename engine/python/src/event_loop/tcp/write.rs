//! Writing: at once while nothing waits, the rest when the socket takes more.

use std::collections::VecDeque;
use std::io::IoSlice;
use std::os::fd::BorrowedFd;

use pyo3::exceptions::{PyOSError, PyRuntimeError, PyTypeError};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyMemoryView};
use rustix::io::Errno;

use super::super::handle::lock;
use super::super::poll::WRITE;
use super::TcpTransport;

/// As `constants.LOG_THRESHOLD_FOR_CONNLOST_WRITES`.
const WARN_AFTER: u32 = 5;
/// Pieces given to one `writev`.
const PIECES: usize = 64;

/// What the socket has not taken yet.
#[derive(Default)]
pub(super) struct Outgoing {
    pieces: VecDeque<Vec<u8>>,
    /// Sent already of the first piece.
    sent: usize,
    size: usize,
}

impl Outgoing {
    pub(super) fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub(super) fn len(&self) -> usize {
        self.size
    }

    pub(super) fn clear(&mut self) {
        self.pieces = VecDeque::new();
        self.sent = 0;
        self.size = 0;
    }

    fn push(&mut self, data: &[u8]) {
        if !data.is_empty() {
            self.size += data.len();
            self.pieces.push_back(data.to_vec());
        }
    }

    /// One `writev` of what waits.
    fn send(&mut self, fd: BorrowedFd<'_>) -> rustix::io::Result<()> {
        let mut slices = [IoSlice::new(&[]); PIECES];
        let mut count = 0;
        for (slot, piece) in slices.iter_mut().zip(&self.pieces) {
            *slot = IoSlice::new(if count == 0 { &piece[self.sent..] } else { piece });
            count += 1;
        }
        let mut taken = rustix::io::writev(fd, &slices[..count])?;
        self.size -= taken;
        taken += self.sent;
        while let Some(first) = self.pieces.front() {
            if taken < first.len() {
                break;
            }
            taken -= first.len();
            self.pieces.pop_front();
        }
        self.sent = taken;
        Ok(())
    }
}

/// The error that Python raises for this number, such as `BrokenPipeError`.
pub(super) fn os_error(py: Python<'_>, errno: Errno) -> Py<PyAny> {
    let code = errno.raw_os_error();
    let said = py.import("os").and_then(|os| os.call_method1("strerror", (code,))?.extract::<String>());
    PyOSError::new_err((code, said.unwrap_or_default())).into_value(py).into_any()
}

pub(super) fn retry(errno: Errno) -> bool {
    errno == Errno::AGAIN || errno == Errno::INTR
}

/// Where the bytes of an object with the buffer protocol are, while `body` runs.
/// Only one that was asked for with `PyBUF_WRITABLE` may be written.
pub(super) fn with_buffer<T>(data: &Bound<'_, PyAny>, flags: std::ffi::c_int, body: impl FnOnce(*mut u8, usize) -> T) -> PyResult<T> {
    let mut view = ffi::Py_buffer::new();
    // SAFETY: the view is released below; its memory stays while it is held.
    if unsafe { ffi::PyObject_GetBuffer(data.as_ptr(), &mut view, flags) } != 0 {
        return Err(PyErr::fetch(data.py()));
    }
    let result = body(view.buf.cast(), view.len as usize);
    unsafe { ffi::PyBuffer_Release(&mut view) };
    Ok(result)
}

fn with_bytes<T>(data: &Bound<'_, PyAny>, body: impl FnOnce(&[u8]) -> T) -> PyResult<T> {
    with_buffer(data, ffi::PyBUF_SIMPLE, |start, length| {
        // SAFETY: a simple view is one run of `length` bytes, and they are only read.
        body(if length == 0 { &[] } else { unsafe { std::slice::from_raw_parts(start, length) } })
    })
}

fn check(data: &Bound<'_, PyAny>) -> PyResult<()> {
    if data.is_instance_of::<PyBytes>() || data.is_instance_of::<PyByteArray>() || data.is_instance_of::<PyMemoryView>() {
        return Ok(());
    }
    let name = data.get_type().name()?;
    Err(PyTypeError::new_err(format!("data argument must be a bytes, bytearray, or memoryview object, not '{name}'")))
}

/// A write on a connection that is lost is only counted, with a warning when it goes on.
fn dropped(py: Python<'_>, transport: &TcpTransport) -> PyResult<bool> {
    let before = {
        let mut inner = lock(&transport.inner);
        if inner.lost == 0 {
            return Ok(false);
        }
        inner.lost += 1;
        inner.lost - 1
    };
    if before >= WARN_AFTER {
        let log = py.import("asyncio.log")?.getattr("logger")?;
        log.call_method1("warning", ("socket.send() raised exception.",))?;
    }
    Ok(true)
}

fn failed(slf: &Bound<'_, TcpTransport>, errno: Errno) -> PyResult<()> {
    let py = slf.py();
    slf.call_method1(intern!(py, "_fatal_error"), (os_error(py, errno), "Fatal write error on socket transport"))?;
    Ok(())
}

pub(super) fn maybe_pause(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    {
        let mut inner = lock(&slf.get().inner);
        if inner.out.len() <= inner.high || inner.protocol_paused {
            return Ok(());
        }
        inner.protocol_paused = true;
    }
    slf.call_method1(intern!(slf.py(), "_flow"), ("pause_writing",))?;
    Ok(())
}

fn maybe_resume(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    {
        let mut inner = lock(&slf.get().inner);
        if !inner.protocol_paused || inner.out.len() > inner.low {
            return Ok(());
        }
        inner.protocol_paused = false;
    }
    slf.call_method1(intern!(slf.py(), "_flow"), ("resume_writing",))?;
    Ok(())
}

fn refuse(transport: &TcpTransport, method: &str) -> PyResult<()> {
    let inner = lock(&transport.inner);
    if inner.eof {
        return Err(PyRuntimeError::new_err(format!("Cannot call {method}() after write_eof()")));
    }
    if inner.drained.is_some() {
        return Err(PyRuntimeError::new_err(format!("unable to {method}; sendfile is in progress")));
    }
    Ok(())
}

/// Tells who waits for the buffer to be empty.
fn drained(py: Python<'_>, transport: &TcpTransport, error: Option<&Py<PyAny>>) -> PyResult<()> {
    let waiter = lock(&transport.inner).drained.as_ref().map(|waiter| waiter.clone_ref(py));
    let Some(waiter) = waiter else {
        return Ok(());
    };
    if !waiter.call_method0(py, intern!(py, "done"))?.is_truthy(py)? {
        match error {
            Some(error) => waiter.call_method1(py, intern!(py, "set_exception"), (error,))?,
            None => waiter.call_method1(py, intern!(py, "set_result"), (py.None(),))?,
        };
    }
    Ok(())
}

pub(super) fn write(slf: &Bound<'_, TcpTransport>, data: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = slf.py();
    check(data)?;
    let this = slf.get();
    refuse(this, "write")?;
    if !data.is_truthy()? || dropped(py, this)? {
        return Ok(());
    }
    // The view is taken before the lock: for a memoryview that may run Python.
    let (watch, error) = with_bytes(data, |bytes| {
        let mut inner = lock(&this.inner);
        let mut rest = bytes;
        let idle = inner.out.is_empty();
        if idle && inner.fd >= 0 {
            // SAFETY: the socket is open until `connection_lost` is over.
            match rustix::io::write(unsafe { BorrowedFd::borrow_raw(inner.fd) }, rest) {
                Ok(sent) => rest = &rest[sent..],
                Err(errno) if retry(errno) => {}
                Err(errno) => return (false, Some(errno)),
            }
        }
        inner.out.push(rest);
        (idle && !rest.is_empty(), None)
    })?;
    if let Some(errno) = error {
        return failed(slf, errno);
    }
    if watch {
        TcpTransport::watch(slf, WRITE)?;
    }
    maybe_pause(slf)
}

pub(super) fn writelines(slf: &Bound<'_, TcpTransport>, list: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    refuse(this, "writelines")?;
    if !list.is_truthy()? || dropped(py, this)? {
        return Ok(());
    }
    let was_idle = lock(&this.inner).out.is_empty();
    for data in list.try_iter()? {
        let data = data?;
        if data.is_truthy()? {
            with_bytes(&data, |bytes| lock(&this.inner).out.push(bytes))?;
        }
    }
    if lock(&this.inner).out.is_empty() {
        return Ok(());
    }
    ready(slf)?;
    if !lock(&this.inner).out.is_empty() {
        if was_idle {
            TcpTransport::watch(slf, WRITE)?;
        }
        maybe_pause(slf)?;
    }
    Ok(())
}

/// The socket takes data again.
pub(super) fn ready(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    let error = {
        let mut inner = lock(&this.inner);
        if inner.out.is_empty() || inner.fd < 0 {
            return Ok(());
        }
        // SAFETY: the socket is open until `connection_lost` is over.
        let fd = unsafe { BorrowedFd::borrow_raw(inner.fd) };
        match inner.out.send(fd) {
            Err(errno) if !retry(errno) => {
                inner.out.clear();
                Some(errno)
            }
            _ => None,
        }
    };
    if let Some(errno) = error {
        this.unwatch(py, WRITE)?;
        let error = os_error(py, errno);
        slf.call_method1(intern!(py, "_fatal_error"), (&error, "Fatal write error on socket transport"))?;
        return drained(py, this, Some(&error));
    }
    maybe_resume(slf)?;
    let (done, closing, eof) = {
        let mut inner = lock(&this.inner);
        let done = inner.out.is_empty();
        let closing = done && inner.closing && inner.lost == 0;
        if closing {
            inner.lost += 1;
        }
        (done, closing, inner.eof)
    };
    if done {
        this.unwatch(py, WRITE)?;
        drained(py, this, None)?;
        if closing {
            slf.call_method1(intern!(py, "_call_connection_lost"), (py.None(),))?;
        } else if eof {
            this.shut(py)?;
        }
    }
    Ok(())
}
