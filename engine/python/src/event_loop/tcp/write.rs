//! Per-turn coalesced writes for `TcpTransport` backed by a reusable flat staging buffer.

use std::sync::atomic::Ordering;

use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyMemoryView};

use super::super::LoopCore;
use super::super::gil::drop_py;
use super::super::os::{self, WRITE};
use super::TcpTransport;

const WARN_AFTER: u32 = 5;
const DIRECT_WRITE_THRESHOLD: usize = 64 * 1024;
const SHRINK_THRESHOLD: usize = 256 * 1024;
const KEEP_CAPACITY: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Outgoing {
    buf: Vec<u8>,
    sent: usize,
}

impl Outgoing {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.sent >= self.buf.len()
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.buf.len().saturating_sub(self.sent)
    }

    pub(super) fn clear(&mut self) {
        self.buf.clear();
        self.sent = 0;
        if self.buf.capacity() > SHRINK_THRESHOLD {
            self.buf.shrink_to(KEEP_CAPACITY);
        }
    }

    pub(super) fn release(&mut self) {
        self.buf = Vec::new();
        self.sent = 0;
    }

    #[inline]
    fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.sent >= self.buf.len() {
            self.buf.clear();
            self.sent = 0;
        } else if self.sent > 0 && self.buf.len().saturating_add(data.len()) > self.buf.capacity() {
            let rem = self.buf.len() - self.sent;
            if rem.saturating_add(data.len()) <= self.buf.capacity() {
                self.buf.copy_within(self.sent.., 0);
                self.buf.truncate(rem);
                self.sent = 0;
            }
        }
        self.buf.extend_from_slice(data);
    }

    /// Contiguous `write` loop until drained, `EAGAIN`, or error.
    #[inline]
    fn send(&mut self, fd: i32) -> Result<(), i32> {
        while self.sent < self.buf.len() {
            let taken = os::sock_write(fd, &self.buf[self.sent..])?;
            self.sent += taken;
        }
        self.clear();
        Ok(())
    }

    /// Best-effort single non-blocking send before discarding buffered data on `abort`.
    #[inline]
    pub(super) fn try_send_once(&self, fd: i32) {
        if self.sent < self.buf.len() && fd >= 0 {
            let _ = os::sock_write(fd, &self.buf[self.sent..]);
        }
    }
}

pub(super) fn os_error(py: Python<'_>, code: i32) -> Py<PyAny> {
    os::strerror(py, code)
}

#[inline]
pub(super) fn retry(code: i32) -> bool {
    os::retry_errno(code)
}

pub(super) fn with_buffer<T>(data: &Bound<'_, PyAny>, flags: std::ffi::c_int, body: impl FnOnce(*mut u8, usize) -> T) -> PyResult<T> {
    let mut view = ffi::Py_buffer::new();
    if unsafe { ffi::PyObject_GetBuffer(data.as_ptr(), &mut view, flags) } != 0 {
        return Err(PyErr::fetch(data.py()));
    }
    let result = body(view.buf.cast(), view.len as usize);
    unsafe { ffi::PyBuffer_Release(&mut view) };
    Ok(result)
}

#[inline]
fn with_bytes<T>(data: &Bound<'_, PyAny>, body: impl FnOnce(&[u8]) -> T) -> PyResult<T> {
    if let Ok(bytes) = data.cast_exact::<PyBytes>() {
        return Ok(body(bytes.as_bytes()));
    }
    with_buffer(data, ffi::PyBUF_SIMPLE, |start, length| {
        body(if length == 0 { &[] } else { unsafe { std::slice::from_raw_parts(start, length) } })
    })
}

#[inline]
fn check(data: &Bound<'_, PyAny>) -> PyResult<()> {
    if data.is_instance_of::<PyBytes>() || data.is_instance_of::<PyByteArray>() || data.is_instance_of::<PyMemoryView>() {
        return Ok(());
    }
    let name = data.get_type().name()?;
    Err(PyTypeError::new_err(format!("data argument must be a bytes, bytearray, or memoryview object, not '{name}'")))
}

fn dropped(py: Python<'_>, transport: &TcpTransport) -> PyResult<bool> {
    let before = transport.inner.with(py, |inner| {
        if inner.lost == 0 {
            return None;
        }
        inner.lost += 1;
        Some(inner.lost - 1)
    });
    if let Some(before) = before {
        if before >= WARN_AFTER {
            let log = py.import("asyncio.log")?.getattr("logger")?;
            log.call_method1("warning", ("socket.send() raised exception.",))?;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

fn failed(slf: &Bound<'_, TcpTransport>, errno: i32) -> PyResult<()> {
    let py = slf.py();
    slf.call_method1(intern!(py, "_fatal_error"), (os_error(py, errno), "Fatal write error on socket transport"))?;
    Ok(())
}

pub(super) fn maybe_pause(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let pause = slf.get().inner.with(py, |inner| {
        if inner.out.len() <= inner.high || inner.protocol_paused {
            return false;
        }
        inner.protocol_paused = true;
        true
    });
    if pause {
        slf.call_method1(intern!(py, "_flow"), ("pause_writing",))?;
    }
    Ok(())
}

fn maybe_resume(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let resume = slf.get().inner.with(py, |inner| {
        if !inner.protocol_paused || inner.out.len() > inner.low {
            return false;
        }
        inner.protocol_paused = false;
        true
    });
    if resume {
        slf.call_method1(intern!(py, "_flow"), ("resume_writing",))?;
    }
    Ok(())
}

fn refuse(py: Python<'_>, transport: &TcpTransport, method: &str) -> PyResult<()> {
    transport.inner.with(py, |inner| {
        if inner.eof {
            return Err(PyRuntimeError::new_err(format!("Cannot call {method}() after write_eof()")));
        }
        if inner.drained.is_some() {
            return Err(PyRuntimeError::new_err(format!("unable to {method}; sendfile is in progress")));
        }
        Ok(())
    })
}

fn fail_and_drain(slf: &Bound<'_, TcpTransport>, py: Python<'_>, errno: i32, was_writing: bool) -> PyResult<()> {
    if was_writing {
        slf.get().unwatch(py, WRITE)?;
    }
    failed(slf, errno)?;
    let err = os_error(py, errno);
    let res = drained(py, slf.get(), Some(&err));
    drop_py(py, err);
    res
}

fn drained(py: Python<'_>, transport: &TcpTransport, error: Option<&Py<PyAny>>) -> PyResult<()> {
    let waiter = transport.inner.with(py, |inner| inner.drained.as_ref().map(|w| w.clone_ref(py)));
    let Some(waiter) = waiter else {
        return Ok(());
    };
    let res = (|| -> PyResult<()> {
        if !waiter.call_method0(py, intern!(py, "done"))?.is_truthy(py)? {
            match error {
                Some(error) => waiter.call_method1(py, intern!(py, "set_exception"), (error,))?,
                None => waiter.call_method1(py, intern!(py, "set_result"), (py.None(),))?,
            };
        }
        Ok(())
    })();
    drop_py(py, waiter);
    res
}

enum WriteOutcome {
    Done(bool),
    SentAll(bool),
    Failed(i32, bool),
    Dropped,
}

#[inline]
fn queue_slice(slf: &Bound<'_, TcpTransport>, py: Python<'_>, bytes: &[u8]) -> PyResult<WriteOutcome> {
    let this = slf.get();
    this.inner.with(py, |inner| -> PyResult<WriteOutcome> {
        if inner.eof {
            return Err(PyRuntimeError::new_err("Cannot call write() after write_eof()"));
        }
        if inner.drained.is_some() {
            return Err(PyRuntimeError::new_err("unable to write; sendfile is in progress"));
        }
        if inner.lost > 0 {
            return Ok(WriteOutcome::Dropped);
        }
        if bytes.is_empty() {
            return Ok(WriteOutcome::Done(false));
        }
        let tail = if bytes.len() >= DIRECT_WRITE_THRESHOLD
            && inner.out.is_empty()
            && !inner.pending
            && !inner.closing
            && inner.fd >= 0
        {
            match os::sock_write(inner.fd, bytes) {
                Ok(sent) if sent >= bytes.len() => return Ok(WriteOutcome::SentAll(inner.writing)),
                Ok(sent) => &bytes[sent..],
                Err(errno) if retry(errno) => bytes,
                Err(errno) => return Ok(WriteOutcome::Failed(errno, inner.writing)),
            }
        } else {
            bytes
        };
        inner.out.push(tail);
        if !inner.writing && !inner.pending && inner.fd >= 0 && !inner.out.is_empty() {
            inner.pending = true;
            let core = this.core.bind(py).get();
            core.has_pending_writes.store(true, Ordering::Relaxed);
            core.local.with(py, |state| state.pending_writes.push(slf.clone().unbind()));
        }
        let pause = inner.out.len() > inner.high && !inner.protocol_paused;
        if pause {
            inner.protocol_paused = true;
        }
        Ok(WriteOutcome::Done(pause))
    })
}

#[inline]
fn finish_write(slf: &Bound<'_, TcpTransport>, py: Python<'_>, outcome: WriteOutcome) -> PyResult<()> {
    match outcome {
        WriteOutcome::Dropped => {
            dropped(py, slf.get())?;
            Ok(())
        }
        WriteOutcome::SentAll(was_writing) => {
            if was_writing {
                slf.get().unwatch(py, WRITE)?;
            }
            drained(py, slf.get(), None)
        }
        WriteOutcome::Failed(errno, was_writing) => fail_and_drain(slf, py, errno, was_writing),
        WriteOutcome::Done(true) => {
            slf.call_method1(intern!(py, "_flow"), ("pause_writing",))?;
            Ok(())
        }
        WriteOutcome::Done(false) => Ok(()),
    }
}

#[inline]
pub(super) fn write(slf: &Bound<'_, TcpTransport>, data: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = slf.py();
    let outcome = if let Ok(bytes) = data.cast_exact::<PyBytes>() {
        queue_slice(slf, py, bytes.as_bytes())?
    } else {
        check(data)?;
        if !data.is_truthy()? {
            queue_slice(slf, py, &[])?
        } else {
            with_buffer(data, ffi::PyBUF_SIMPLE, |start, length| {
                let slice = if length == 0 { &[] } else { unsafe { std::slice::from_raw_parts(start, length) } };
                queue_slice(slf, py, slice)
            })??
        }
    };
    finish_write(slf, py, outcome)
}

pub(super) fn writelines(slf: &Bound<'_, TcpTransport>, list: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    refuse(py, this, "writelines")?;
    if !list.is_truthy()? || dropped(py, this)? {
        return Ok(());
    }
    for data in list.try_iter()? {
        let data = data?;
        if let Ok(bytes) = data.cast_exact::<PyBytes>() {
            let slice = bytes.as_bytes();
            if !slice.is_empty() {
                this.inner.with(py, |inner| inner.out.push(slice));
            }
        } else if data.is_truthy()? {
            with_bytes(&data, |bytes| {
                if !bytes.is_empty() {
                    this.inner.with(py, |inner| inner.out.push(bytes));
                }
            })?;
        }
    }
    let (queue, pause) = this.inner.with(py, |inner| {
        let queue = if !inner.writing && !inner.pending && inner.fd >= 0 && !inner.out.is_empty() {
            inner.pending = true;
            true
        } else {
            false
        };
        let pause = if inner.out.len() > inner.high && !inner.protocol_paused {
            inner.protocol_paused = true;
            true
        } else {
            false
        };
        (queue, pause)
    });
    if queue {
        let core = this.core.bind(py).get();
        core.has_pending_writes.store(true, Ordering::Relaxed);
        core.local.with(py, |state| state.pending_writes.push(slf.clone().unbind()));
    }
    if pause {
        slf.call_method1(intern!(py, "_flow"), ("pause_writing",))?;
    }
    Ok(())
}

/// Flushes all writes accumulated during the turn in one contiguous write per socket.
#[inline]
pub(crate) fn flush_pending(py: Python<'_>, core: &LoopCore) -> PyResult<()> {
    let mut first: Option<PyErr> = None;
    loop {
        let batch = core.local.with(py, |state| {
            if state.pending_writes.is_empty() {
                core.has_pending_writes.store(false, Ordering::Relaxed);
                None
            } else {
                Some(std::mem::take(&mut state.pending_writes))
            }
        });
        let Some(batch) = batch else {
            return first.map_or(Ok(()), Err);
        };
        for transport in batch {
            let res = flush_one(transport.bind(py));
            drop_py(py, transport);
            if let Err(err) = res {
                if first.is_none() {
                    first = Some(err);
                } else {
                    err.write_unraisable(py, None);
                }
            }
        }
    }
}

/// Attempts to flush `slf` now; arms `WRITE` on `epoll` if `EAGAIN`.
pub(super) fn flush_one(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    flush_one_mode(slf, false)
}

/// Flushes pending writes during `close()`, deferring `connection_lost` via `call_soon`.
pub(super) fn flush_on_close(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    flush_one_mode(slf, true)
}

fn flush_one_mode(slf: &Bound<'_, TcpTransport>, defer_lost: bool) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    let (error, watch_write, was_writing) = this.inner.with(py, |inner| {
        inner.pending = false;
        if inner.out.is_empty() || inner.fd < 0 {
            return (None, false, inner.writing);
        }
        match inner.out.send(inner.fd) {
            Err(errno) if !retry(errno) => {
                inner.out.clear();
                (Some(errno), false, inner.writing)
            }
            _ => {
                let remaining = !inner.out.is_empty();
                (None, remaining && !inner.writing, inner.writing)
            }
        }
    });
    if let Some(errno) = error {
        return fail_and_drain(slf, py, errno, was_writing);
    }
    if watch_write {
        TcpTransport::watch(slf, WRITE)?;
    }
    maybe_resume(slf)?;
    let (done, unwatch_write, closing, eof) = this.inner.with(py, |inner| {
        let done = inner.out.is_empty();
        let closing = done && inner.closing && inner.lost == 0;
        if closing {
            inner.lost += 1;
        }
        (done, done && inner.writing, closing, inner.eof)
    });
    if done {
        if unwatch_write {
            this.unwatch(py, WRITE)?;
        }
        drained(py, this, None)?;
        if closing {
            if defer_lost {
                TcpTransport::lose(slf, py.None())?;
            } else {
                slf.call_method1(intern!(py, "_call_connection_lost"), (py.None(),))?;
            }
        } else if eof && let Err(error) = this.shut(py) {
            // This runs for the loop and not for a caller: only this connection ends.
            slf.call_method1(intern!(py, "_fatal_error"), (error.into_value(py), "Fatal write error on socket transport"))?;
        }
    }
    Ok(())
}

/// Socket became writable from `epoll`.
pub(in crate::event_loop) fn ready(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    flush_one(slf)
}
