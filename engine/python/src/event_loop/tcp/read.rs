//! Reading: one `recv` for each time the socket is ready, as asyncio.

use std::os::fd::BorrowedFd;

use pyo3::exceptions::{PyKeyboardInterrupt, PyRuntimeError, PySystemExit};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use rustix::io::Errno;

use super::super::handle::lock;
use super::super::poll::READ;
use super::write::{os_error, retry, with_buffer};
use super::{Takes, TcpTransport, stream};

/// As `_SelectorTransport.max_size`.
const MOST: usize = 256 * 1024;

/// A failure of the protocol ends the connection, not the loop.
fn call_failed(slf: &Bound<'_, TcpTransport>, error: PyErr, what: &str) -> PyResult<()> {
    let py = slf.py();
    if error.is_instance_of::<PyKeyboardInterrupt>(py) || error.is_instance_of::<PySystemExit>(py) {
        return Err(error);
    }
    slf.call_method1(intern!(py, "_fatal_error"), (error.into_value(py), what))?;
    Ok(())
}

fn read_failed(slf: &Bound<'_, TcpTransport>, errno: Errno) -> PyResult<()> {
    if retry(errno) {
        return Ok(());
    }
    let py = slf.py();
    slf.call_method1(intern!(py, "_fatal_error"), (os_error(py, errno), "Fatal read error on socket transport"))?;
    Ok(())
}

fn receive(fd: i32, into: &mut [u8]) -> Result<usize, Errno> {
    // SAFETY: the socket is open until `connection_lost` is over.
    rustix::io::read(unsafe { BorrowedFd::borrow_raw(fd) }, into)
}

/// The other side writes no more.
fn end(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let kept = slf.get().protocol(py)?.call_method0(py, intern!(py, "eof_received"));
    match kept.and_then(|kept| kept.bind(py).is_truthy()) {
        Ok(true) => slf.get().unwatch(py, READ),
        Ok(false) => TcpTransport::close(slf),
        Err(error) => call_failed(slf, error, "Fatal error: protocol.eof_received() call failed."),
    }
}

/// Reads into the buffer of a `BufferedProtocol`.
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
        // SAFETY: a writable view of `length` bytes, held while we fill it.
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

/// Gives the data on, by the short way to a `StreamReader` where it may.
fn deliver(slf: &Bound<'_, TcpTransport>, data: &[u8]) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    let protocol = this.protocol(py)?.into_bound(py);
    let originals = match &lock(&this.inner).takes {
        Takes::Stream(originals) => Some(originals.clone_ref(py)),
        _ => None,
    };
    if let Some(originals) = originals
        && stream::feed(&protocol, originals.bind(py), data)?
    {
        return Ok(());
    }
    protocol.call_method1(intern!(py, "data_received"), (PyBytes::new(py, data),))?;
    Ok(())
}

pub(super) fn ready(slf: &Bound<'_, TcpTransport>) -> PyResult<()> {
    let py = slf.py();
    let this = slf.get();
    let (fd, buffered) = {
        let inner = lock(&this.inner);
        if inner.lost > 0 || inner.fd < 0 {
            return Ok(());
        }
        (inner.fd, matches!(inner.takes, Takes::Buffered))
    };
    if buffered {
        return into_theirs(slf, fd);
    }
    // One buffer for all connections of the loop; a fresh one only when nested.
    let core = this.core.bind(py).get();
    let mut buffer = std::mem::take(&mut *lock(&core.buffer));
    buffer.resize(MOST, 0);
    let result = match receive(fd, &mut buffer) {
        Err(errno) => read_failed(slf, errno),
        Ok(0) => end(slf),
        Ok(count) => {
            deliver(slf, &buffer[..count]).or_else(|error| call_failed(slf, error, "Fatal error: protocol.data_received() call failed."))
        }
    };
    *lock(&core.buffer) = buffer;
    result
}
