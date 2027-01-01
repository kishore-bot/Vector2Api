//! Non-TLS TCP transport backed by `GilCell` and direct `LoopCore` dispatch.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize};

use pyo3::exceptions::PyRuntimeError;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use super::LoopCore;
use super::gil::GilCell;
use super::os::{READ, WRITE};
use super::schedule::{unwatch, watch_transport};

pub(super) mod read;
mod stream;
pub(in crate::event_loop) mod stream_fast;
pub(super) mod write;

pub(super) struct StreamCache {
    pub(super) originals: Py<PyTuple>,
    pub(super) proto_ver: AtomicU32,
    pub(super) reader_tp: AtomicUsize,
    pub(super) reader_ver: AtomicU32,
}

/// Where incoming bytes go, decided when the protocol is set.
enum Takes {
    Data,
    Buffered,
    /// An unmodified `StreamReaderProtocol`, with cached asyncio originals and type versions.
    Stream(Arc<StreamCache>),
}

struct Inner {
    sock: Option<Py<PyAny>>,
    protocol: Option<Py<PyAny>>,
    fd: i32,
    takes: Takes,
    out: write::Outgoing,
    drained: Option<Py<PyAny>>,
    high: usize,
    low: usize,
    protocol_paused: bool,
    paused: bool,
    closing: bool,
    eof: bool,
    reading: bool,
    writing: bool,
    pending: bool,
    lost: u32,
}

#[pyclass(subclass, frozen, module = "vector2._engine")]
pub(super) struct TcpTransport {
    core: Py<LoopCore>,
    context: Option<Py<PyAny>>,
    inner: GilCell<Inner>,
}

impl TcpTransport {
    fn watch(slf: &Bound<'_, Self>, side: u32) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let fd = this.inner.with(py, |inner| {
            if inner.fd < 0 {
                return -1;
            }
            if side == READ {
                inner.reading = true;
            } else {
                inner.writing = true;
            }
            inner.fd
        });
        if fd < 0 {
            return Ok(());
        }
        watch_transport(this.core.get(), py, fd, side, slf.clone().unbind())
    }

    fn unwatch(&self, py: Python<'_>, side: u32) -> PyResult<()> {
        let fd = self.inner.with(py, |inner| {
            if side == READ {
                inner.reading = false;
            } else {
                inner.writing = false;
            }
            inner.fd
        });
        if fd >= 0 {
            unwatch(self.core.get(), py, fd, side)?;
        }
        Ok(())
    }

    pub(super) fn lose(slf: &Bound<'_, Self>, error: Py<PyAny>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let context = PyDict::new(py);
        context.set_item(intern!(py, "context"), &this.context)?;
        let lost = slf.getattr(intern!(py, "_call_connection_lost"))?;
        this.core.bind(py).call_method(intern!(py, "call_soon"), (lost, error), Some(&context))?;
        Ok(())
    }

    fn close_now(slf: &Bound<'_, Self>, error: Py<PyAny>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let (writing, reading) = this.inner.with(py, |inner| {
            if inner.lost > 0 {
                return (false, false);
            }
            if inner.pending && error.is_none(py) {
                inner.out.try_send_once(inner.fd);
            }
            let writing = inner.writing || !inner.out.is_empty();
            inner.out.clear();
            inner.pending = false;
            inner.writing = false;
            let reading = inner.reading || !inner.closing;
            inner.reading = false;
            inner.closing = true;
            inner.lost += 1;
            (writing, reading)
        });
        if writing {
            this.unwatch(py, WRITE)?;
        }
        if reading {
            this.unwatch(py, READ)?;
        }
        Self::lose(slf, error)
    }

    fn protocol(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let protocol = self.inner.with(py, |inner| inner.protocol.as_ref().map(|p| p.clone_ref(py)));
        protocol.ok_or_else(|| PyRuntimeError::new_err("the connection is lost"))
    }

    fn socket(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.inner.with(py, |inner| inner.sock.as_ref().map(|s| s.clone_ref(py)))
    }

    fn shut(&self, py: Python<'_>) -> PyResult<()> {
        if let Some(sock) = self.socket(py) {
            let how = py.import(intern!(py, "socket"))?.getattr(intern!(py, "SHUT_WR"))?;
            sock.call_method1(py, intern!(py, "shutdown"), (how,))?;
        }
        Ok(())
    }
}

#[pymethods]
impl TcpTransport {
    #[new]
    #[pyo3(signature = (core, sock, context, *_rest))]
    fn new(core: Py<LoopCore>, sock: Bound<'_, PyAny>, context: Option<Py<PyAny>>, _rest: &Bound<'_, PyTuple>) -> PyResult<Self> {
        let py = sock.py();
        let fd: i32 = sock.call_method0(intern!(py, "fileno"))?.extract()?;
        let context = match context {
            Some(ctx) => Some(ctx),
            // SAFETY: GIL is held; captures connection context on Python < 3.15 where `context=None`.
            None => Some(unsafe { Bound::from_owned_ptr_or_err(py, pyo3::ffi::PyContext_CopyCurrent()) }?.unbind()),
        };
        let inner = Inner {
            sock: Some(sock.unbind()),
            protocol: None,
            fd,
            takes: Takes::Data,
            out: write::Outgoing::default(),
            drained: None,
            high: 64 * 1024,
            low: 16 * 1024,
            protocol_paused: false,
            paused: false,
            closing: false,
            eof: false,
            reading: false,
            writing: false,
            pending: false,
            lost: 0,
        };
        Ok(Self { core, context, inner: GilCell::new(inner) })
    }

    fn _set_protocol(&self, py: Python<'_>, protocol: Py<PyAny>, buffered: bool, stream: Option<Py<PyTuple>>) {
        let takes = match stream {
            _ if buffered => Takes::Buffered,
            Some(originals) => Takes::Stream(Arc::new(StreamCache {
                originals,
                proto_ver: AtomicU32::new(0),
                reader_tp: AtomicUsize::new(0),
                reader_ver: AtomicU32::new(0),
            })),
            None => Takes::Data,
        };
        let old = self.inner.with(py, |inner| (std::mem::replace(&mut inner.takes, takes), inner.protocol.replace(protocol)));
        drop(old);
    }

    fn get_protocol(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.inner.with(py, |inner| inner.protocol.as_ref().map(|p| p.clone_ref(py)))
    }

    fn is_closing(&self, py: Python<'_>) -> bool {
        self.inner.with(py, |inner| inner.closing)
    }

    fn is_reading(&self, py: Python<'_>) -> bool {
        self.inner.with(py, |inner| !inner.closing && !inner.paused)
    }

    fn _start_reading(slf: &Bound<'_, Self>) -> PyResult<()> {
        if slf.get().is_reading(slf.py()) {
            Self::watch(slf, READ)?;
        }
        Ok(())
    }

    fn pause_reading(&self, py: Python<'_>) -> PyResult<()> {
        let changed = self.inner.with(py, |inner| {
            if inner.closing || inner.paused {
                return false;
            }
            inner.paused = true;
            true
        });
        if changed {
            self.unwatch(py, READ)?;
        }
        Ok(())
    }

    fn resume_reading(slf: &Bound<'_, Self>) -> PyResult<()> {
        let changed = slf.get().inner.with(slf.py(), |inner| {
            if inner.closing || !inner.paused {
                return false;
            }
            inner.paused = false;
            true
        });
        if changed {
            Self::watch(slf, READ)?;
        }
        Ok(())
    }

    fn close(slf: &Bound<'_, Self>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let already = this.inner.with(py, |inner| {
            if inner.closing {
                return true;
            }
            inner.closing = true;
            false
        });
        if already {
            return Ok(());
        }
        this.unwatch(py, READ)?;
        if this.inner.with(py, |inner| inner.pending) {
            write::flush_on_close(slf)?;
        }
        let drained = this.inner.with(py, |inner| {
            let drained = inner.out.is_empty();
            if drained && inner.lost == 0 {
                inner.lost += 1;
                true
            } else {
                false
            }
        });
        if drained {
            this.unwatch(py, WRITE)?;
            Self::lose(slf, py.None())?;
        }
        Ok(())
    }

    fn abort(slf: &Bound<'_, Self>) -> PyResult<()> {
        Self::close_now(slf, slf.py().None())
    }

    fn _force_close(slf: &Bound<'_, Self>, exc: Py<PyAny>) -> PyResult<()> {
        Self::close_now(slf, exc)
    }

    fn write_eof(slf: &Bound<'_, Self>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let (skip, has_pending) = this.inner.with(py, |inner| {
            if inner.closing || inner.eof {
                return (true, false);
            }
            inner.eof = true;
            (false, inner.pending)
        });
        if skip {
            return Ok(());
        }
        if has_pending {
            write::flush_one(slf)?;
        }
        let now = this.inner.with(py, |inner| inner.out.is_empty() && inner.lost == 0);
        if now { this.shut(py) } else { Ok(()) }
    }

    fn can_write_eof(&self) -> bool {
        true
    }

    fn _set_empty_waiter(&self, py: Python<'_>, waiter: Option<Py<PyAny>>) {
        let old = self.inner.with(py, |inner| std::mem::replace(&mut inner.drained, waiter));
        drop(old);
    }

    #[getter(_empty_waiter)]
    fn private_empty_waiter(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.inner.with(py, |inner| inner.drained.as_ref().map(|w| w.clone_ref(py)))
    }

    fn get_write_buffer_size(&self, py: Python<'_>) -> usize {
        self.inner.with(py, |inner| inner.out.len())
    }

    fn get_write_buffer_limits(&self, py: Python<'_>) -> (usize, usize) {
        self.inner.with(py, |inner| (inner.low, inner.high))
    }

    fn _set_limits(slf: &Bound<'_, Self>, high: usize, low: usize) -> PyResult<()> {
        slf.get().inner.with(slf.py(), |inner| (inner.high, inner.low) = (high, low));
        write::maybe_pause(slf)
    }

    fn write(slf: &Bound<'_, Self>, data: &Bound<'_, PyAny>) -> PyResult<()> {
        write::write(slf, data)
    }

    fn writelines(slf: &Bound<'_, Self>, list_of_data: &Bound<'_, PyAny>) -> PyResult<()> {
        write::writelines(slf, list_of_data)
    }

    fn _write_ready(slf: &Bound<'_, Self>) -> PyResult<()> {
        write::ready(slf)
    }

    fn _read_ready(slf: &Bound<'_, Self>) -> PyResult<()> {
        read::ready(slf)
    }

    fn _release(&self, py: Python<'_>) {
        let held = self.inner.with(py, |inner| {
            inner.fd = -1;
            inner.pending = false;
            inner.reading = false;
            inner.writing = false;
            (inner.sock.take(), inner.protocol.take(), inner.drained.take(), std::mem::replace(&mut inner.takes, Takes::Data))
        });
        drop(held);
    }

    #[getter(_sock)]
    fn private_sock(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.socket(py)
    }

    #[getter(_sock_fd)]
    fn private_fd(&self, py: Python<'_>) -> i32 {
        self.inner.with(py, |inner| inner.fd)
    }

    #[getter(_protocol_paused)]
    fn private_protocol_paused(&self, py: Python<'_>) -> bool {
        self.inner.with(py, |inner| inner.protocol_paused)
    }

    #[getter(_loop)]
    fn private_loop(&self, py: Python<'_>) -> Py<LoopCore> {
        self.core.clone_ref(py)
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.core)?;
        visit.call(&self.context)?;
        self.inner
            .traverse(|inner| {
                visit.call(&inner.sock)?;
                visit.call(&inner.drained)?;
                visit.call(&inner.protocol)?;
                if let Takes::Stream(cache) = &inner.takes {
                    visit.call(&cache.originals)?;
                }
                Ok(())
            })
            .unwrap_or(Ok(()))
    }

    fn __clear__(&self, py: Python<'_>) {
        self._release(py);
    }
}
