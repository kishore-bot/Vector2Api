//! Direct socket reads, bypassing Python handles and PyO3 method lookup.

use pyo3::exceptions::{PyKeyboardInterrupt, PyRuntimeError, PySystemExit};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use super::super::os::{self, READ};
use super::write::{os_error, retry, with_buffer};
use super::{Takes, TcpTransport, stream};

/// Base read buffer; grows dynamically up to `MOST` when saturated and shrinks on idle small reads.
const BASE_READ: usize = 64 * 1024;
const MOST: usize = 256 * 1024;

#[cold]
#[inline(never)]
fn call_failed(slf: &Bound<'_, TcpTransport>, error: PyErr, what: &str) -> PyResult<()> {
    let py = slf.py();
    if error.is_instance_of::<PyKeyboardInterrupt>(py) || error.is_instance_of::<PySystemExit>(py) {
        return Err(error);
    }
    slf.call_method1(intern!(py, "_fatal_error"), (error.into_value(py), what))?;
    Ok(())
}

#[cold]
#[inline(never)]
fn read_failed(slf: &Bound<'_, TcpTransport>, errno: i32) -> PyResult<()> {
    if retry(errno) {
        return Ok(());
    }
    let py = slf.py();
    slf.call_method1(intern!(py, "_fatal_error"), (os_error(py, errno), "Fatal read error on socket transport"))?;
    Ok(())
}

#[inline]
fn receive(fd: i32, into: &mut [u8]) -> Result<usize, i32> {
    os::sock_read(fd, into)
}

#[cold]
#[inline(never)]
fn end(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let kept = slf.get().protocol(py)?.call_method0(py, intern!(py, "eof_received"));
    match kept.and_then(|kept| kept.bind(py).is_truthy()) {
        Ok(true) => slf.get().unwatch(py, READ),
        Ok(false) => TcpTransport::close(slf),
        Err(error) => call_failed(slf, error, "Fatal error: protocol.eof_received() call failed."),
    }
}

#[inline(never)]
fn into_theirs(slf: &Bound<'_, TcpTransport>, fd: i32) -> PyResult<()> {
    let py = slf.py();
    let protocol = slf.get().protocol(py)?.into_bound(py);
    let buffer = protocol.call_method1(intern!(py, "get_buffer"), (-1,)).and_then(|buffer| {
        if buffer.len()? == 0 {
            return Err(PyRuntimeError::new_err("get_buffer() returned an empty buffer"));
        }
        Ok(buffer)
    });
    let buffer = match buffer {
        Ok(buffer) => buffer,
        Err(error) => return call_failed(slf, error, "Fatal error: protocol.get_buffer() call failed."),
    };
    let received = with_buffer(&buffer, ffi::PyBUF_WRITABLE, |start, length| {
        receive(fd, unsafe { std::slice::from_raw_parts_mut(start, length) })
    });
    match received {
        Err(error) => call_failed(slf, error, "Fatal read error on socket transport"),
        Ok(Err(errno)) => read_failed(slf, errno),
        Ok(Ok(0)) => end(slf),
        Ok(Ok(count)) => match protocol.call_method1(intern!(py, "buffer_updated"), (count,)) {
            Ok(_) => Ok(()),
            Err(error) => call_failed(slf, error, "Fatal error: protocol.buffer_updated() call failed."),
        },
    }
}

#[inline]
fn with_context<R>(py: Python<'_>, context: Option<*mut ffi::PyObject>, body: impl FnOnce() -> PyResult<R>) -> PyResult<R> {
    if let Some(ctx) = context
        && unsafe { ffi::PyContext_Enter(ctx) } != 0
    {
        return Err(PyErr::fetch(py));
    }
    let result = body();
    if let Some(ctx) = context
        && unsafe { ffi::PyContext_Exit(ctx) } != 0
    {
        return Err(PyErr::fetch(py));
    }
    result
}

#[inline(never)]
fn deliver_bytes(protocol: &Bound<'_, PyAny>, context: Option<*mut ffi::PyObject>, data: &[u8]) -> PyResult<()> {
    let py = protocol.py();
    with_context(py, context, || {
        protocol.call_method1(intern!(py, "data_received"), (PyBytes::new(py, data),))?;
        Ok(())
    })
}

#[cold]
#[inline(never)]
fn on_deliver_error(slf: &Bound<'_, TcpTransport>, context: Option<*mut ffi::PyObject>, error: PyErr) -> PyResult<()> {
    with_context(slf.py(), context, || call_failed(slf, error, "Fatal error: protocol.data_received() call failed."))
}

#[inline]
fn deliver(
    slf: &Bound<'_, TcpTransport>,
    protocol: &Bound<'_, PyAny>,
    cache: Option<&super::StreamCache>,
    context: Option<*mut ffi::PyObject>,
    data: &[u8],
) -> PyResult<()> {
    let core = slf.get().core.bind(slf.py()).get();
    if let Some(cache) = cache
        && stream::feed(core, protocol, cache, data)?
    {
        return Ok(());
    }
    deliver_bytes(protocol, context, data)
}

#[inline(never)]
pub(in crate::event_loop) fn ready(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    let (fd, buffered, protocol, cache) = this.inner.with(py, |inner| {
        if inner.lost > 0 || inner.fd < 0 || inner.closing || inner.paused {
            return (-1, false, None, None);
        }
        let buffered = matches!(inner.takes, Takes::Buffered);
        let cache = match &inner.takes {
            Takes::Stream(cache) if !buffered => Some(cache.clone_ref(py)),
            _ => None,
        };
        let protocol = if !buffered { inner.protocol.as_ref().map(|p| p.clone_ref(py)) } else { None };
        (inner.fd, buffered, protocol, cache)
    });
    if fd < 0 {
        if let Some(protocol) = protocol {
            super::super::gil::drop_py(py, protocol);
        }
        if let Some(cache) = cache {
            super::super::gil::drop_py(py, cache);
        }
        return Ok(());
    }
    let context = this.context.as_ref().map(|ctx| ctx.as_ptr());
    if buffered {
        return with_context(py, context, || into_theirs(slf, fd));
    }
    let Some(protocol) = protocol else {
        if let Some(cache) = cache {
            super::super::gil::drop_py(py, cache);
        }
        return Err(PyRuntimeError::new_err("the connection is lost"));
    };
    let core = this.core.bind(py).get();
    let (mut buffer, small_reads) = core.local.with(py, |state| {
        (std::mem::take(&mut state.buffer), state.small_reads)
    });
    if buffer.capacity() < BASE_READ {
        buffer.reserve(BASE_READ - buffer.len());
    }
    let cap = buffer.capacity();
    let (result, next_small) = match os::sock_read_buf(fd, &mut buffer) {
        Err(errno) => (with_context(py, context, || read_failed(slf, errno)), small_reads),
        Ok(0) => (with_context(py, context, || end(slf)), small_reads),
        Ok(count) => {
            let res = match deliver(slf, protocol.bind(py), cache.as_ref().map(|c| c.bind(py).get()), context, &buffer[..count]) {
                Ok(()) => Ok(()),
                Err(error) => on_deliver_error(slf, context, error),
            };
            let next = if count == cap && cap < MOST {
                let target = (cap * 2).min(MOST);
                buffer.reserve(target - buffer.len());
                0
            } else if cap > BASE_READ && count <= 8192 {
                let s = small_reads.saturating_add(1);
                if s >= 64 {
                    buffer = Vec::with_capacity(BASE_READ);
                    0
                } else {
                    s
                }
            } else {
                0
            };
            (res, next)
        }
    };
    super::super::gil::drop_py(py, protocol);
    if let Some(cache) = cache {
        super::super::gil::drop_py(py, cache);
    }
    core.local.with(py, |state| {
        state.buffer = buffer;
        state.small_reads = next_small;
    });
    result
}
