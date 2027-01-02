//! Non-TLS TCP transport backed by `GilCell` and direct `LoopCore` dispatch.

use std::sync::atomic::Ordering;

use pyo3::exceptions::PyRuntimeError;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use super::LoopCore;
use super::gil::{GilCell, drop_py};
use super::handle::{Args, Call};
use super::os::{READ, WRITE};
use super::schedule::{push_local, unwatch, watch_transport};

pub(super) mod read;
mod stream;
pub(in crate::event_loop) mod stream_cache;
pub(in crate::event_loop) mod stream_fast;
mod stream_view;
mod watch;
pub(super) mod write;

pub(super) struct StreamCache {
    pub(super) originals: Py<PyTuple>,
    pub(super) pdict: Option<Py<PyDict>>,
    pub(super) pdict_gen: u64,
    pub(super) proto_ver: u32,
    pub(super) weak: Option<Py<PyAny>>,
    pub(super) rdict_ptr: usize,
}

impl StreamCache {
    pub(super) fn new(originals: Py<PyTuple>) -> Self {
        Self { originals, pdict: None, pdict_gen: 0, proto_ver: 0, weak: None, rdict_ptr: 0 }
    }

    pub(super) fn dispose(self, py: Python<'_>) {
        drop_py(py, self.originals);
        if let Some(d) = self.pdict {
            drop_py(py, d);
        }
        if let Some(w) = self.weak {
            drop_py(py, w);
        }
    }
}

/// Where incoming bytes go, decided when the protocol is set.
enum Takes {
    Data,
    Buffered,
    /// An unmodified `StreamReaderProtocol`, with cached asyncio originals and dict watcher metadata.
    Stream(Box<StreamCache>),
}

struct Inner {
    context: Option<Py<PyAny>>,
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
    /// The writing side was ended: a second time is an error on macOS.
    shut: bool,
    reading: bool,
    writing: bool,
    pending: bool,
    lost: u32,
}

#[pyclass(subclass, frozen, module = "vector2._engine")]
pub(super) struct TcpTransport {
    core: Py<LoopCore>,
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

    fn dispose_stream(&self, py: Python<'_>, cache: StreamCache) {
        if cache.rdict_ptr != 0 {
            let evicted = self.core.bind(py).get().local.with(py, |state| state.readers.evict(cache.rdict_ptr));
            if let Some(slot) = evicted {
                slot.dispose(py);
            }
        }
        cache.dispose(py);
    }

    pub(super) fn lose(slf: &Bound<'_, Self>, error: Py<PyAny>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let core = this.core.bind(py);
        let core_ref = core.get();
        let context = this.inner.with(py, |inner| inner.context.as_ref().map(|c| c.clone_ref(py)));
        let lost = slf.getattr(intern!(py, "_call_connection_lost"))?;
        if !core_ref.closed.load(Ordering::Acquire) && !core_ref.debug.load(Ordering::Relaxed) {
            let ctx = match context {
                Some(ctx) => ctx,
                // SAFETY: GIL is held; fallback if `_release()` cleared `inner.context`.
                None => unsafe { Bound::from_owned_ptr_or_err(py, pyo3::ffi::PyContext_CopyCurrent()) }?.unbind(),
            };
            push_local(core_ref, py, Call { callback: lost.unbind(), args: Args::One(error) }, ctx)?;
            return Ok(());
        }
        let kwargs = PyDict::new(py);
        kwargs.set_item(intern!(py, "context"), &context)?;
        let res = core.call_method(intern!(py, "call_soon"), (lost, error), Some(&kwargs));
        if let Some(ctx) = context {
            drop_py(py, ctx);
        }
        res?;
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
        if self.inner.with(py, |inner| std::mem::replace(&mut inner.shut, true)) {
            return Ok(());
        }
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
            context,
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
            shut: false,
            reading: false,
            writing: false,
            pending: false,
            lost: 0,
        };
        Ok(Self { core, inner: GilCell::new(inner) })
    }

    fn _set_protocol(&self, py: Python<'_>, protocol: Py<PyAny>, buffered: bool, stream: Option<Py<PyTuple>>) -> PyResult<()> {
        let takes = match stream {
            _ if buffered => Takes::Buffered,
            Some(originals) => Takes::Stream(Box::new(StreamCache::new(originals))),
            None => Takes::Data,
        };
        let (old_takes, old_proto) = self
            .inner
            .with(py, |inner| (std::mem::replace(&mut inner.takes, takes), inner.protocol.replace(protocol)));
        if let Takes::Stream(old_cache) = old_takes {
            self.dispose_stream(py, *old_cache);
        }
        if let Some(old_proto) = old_proto {
            drop_py(py, old_proto);
        }
        Ok(())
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
        if let Some(old) = old {
            drop_py(py, old);
        }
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
        let (sock, protocol, drained, context, takes) = self.inner.with(py, |inner| {
            inner.fd = -1;
            inner.pending = false;
            inner.reading = false;
            inner.writing = false;
            inner.out.release();
            (
                inner.sock.take(),
                inner.protocol.take(),
                inner.drained.take(),
                inner.context.take(),
                std::mem::replace(&mut inner.takes, Takes::Data),
            )
        });
        if let Some(s) = sock {
            drop_py(py, s);
        }
        if let Some(p) = protocol {
            drop_py(py, p);
        }
        if let Some(d) = drained {
            drop_py(py, d);
        }
        if let Some(ctx) = context {
            drop_py(py, ctx);
        }
        if let Takes::Stream(c) = takes {
            self.dispose_stream(py, *c);
        }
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
        self.inner
            .traverse(|inner| {
                visit.call(&inner.context)?;
                visit.call(&inner.sock)?;
                visit.call(&inner.drained)?;
                visit.call(&inner.protocol)?;
                if let Takes::Stream(cache) = &inner.takes {
                    visit.call(&cache.originals)?;
                    visit.call(&cache.pdict)?;
                    visit.call(&cache.weak)?;
                }
                Ok(())
            })
            .unwrap_or(Ok(()))
    }

    fn __clear__(&self, py: Python<'_>) {
        self._release(py);
    }
}
