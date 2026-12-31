//! A TCP connection without TLS, as `_SelectorSocketTransport` of asyncio.
//! What runs for each piece of data is here; the start, the end and the errors
//! are in the Python subclass in `vector2._event_loop`.

use std::sync::Mutex;

use pyo3::exceptions::PyRuntimeError;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use super::LoopCore;
use super::handle::{Args, Call, Handle, lock};
use super::poll::{READ, WRITE};
use super::schedule::{unwatch, watch};

mod read;
mod stream;
mod write;

/// Where the data goes, decided when the protocol is set.
enum Takes {
    Data,
    Buffered,
    /// A `StreamReaderProtocol`, with what of asyncio's own must not be replaced.
    Stream(Py<PyTuple>),
}

struct Inner {
    /// None once `connection_lost` is over.
    sock: Option<Py<PyAny>>,
    protocol: Option<Py<PyAny>>,
    fd: i32,
    takes: Takes,
    out: write::Outgoing,
    /// A future of `loop.sendfile`, done once nothing waits.
    drained: Option<Py<PyAny>>,
    high: usize,
    low: usize,
    protocol_paused: bool,
    paused: bool,
    closing: bool,
    eof: bool,
    /// Above zero once `connection_lost` is on its way.
    lost: u32,
}

#[pyclass(subclass, frozen, module = "vector2._engine")]
pub(super) struct TcpTransport {
    core: Py<LoopCore>,
    /// None: as asyncio then, a copy of the context at each registration.
    context: Option<Py<PyAny>>,
    inner: Mutex<Inner>,
}

impl TcpTransport {
    /// The loop calls `_read_ready` or `_write_ready` when the socket is ready.
    fn watch(slf: &Bound<'_, Self>, side: u32) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let fd = lock(&this.inner).fd;
        if fd < 0 {
            return Ok(());
        }
        let name = if side == READ { intern!(py, "_read_ready") } else { intern!(py, "_write_ready") };
        let call = Call { callback: slf.getattr(name)?.unbind(), args: Args::None };
        let context = match &this.context {
            Some(context) => context.clone_ref(py),
            // SAFETY: a new reference, or null with an error set.
            None => unsafe { Bound::from_owned_ptr_or_err(py, pyo3::ffi::PyContext_CopyCurrent()) }?.unbind(),
        };
        let handle = Py::new(py, Handle::new(call, context, None))?.into_any();
        watch(this.core.bind(py), py, fd, side, handle, None)
    }

    fn unwatch(&self, py: Python<'_>, side: u32) -> PyResult<()> {
        let fd = lock(&self.inner).fd;
        if fd >= 0 {
            unwatch(self.core.get(), py, fd, side)?;
        }
        Ok(())
    }

    /// `loop.call_soon(_call_connection_lost, error)` in the context of the connection.
    fn lose(slf: &Bound<'_, Self>, error: Py<PyAny>) -> PyResult<()> {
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
        let (writing, reading) = {
            let mut inner = lock(&this.inner);
            if inner.lost > 0 {
                return Ok(());
            }
            let writing = !inner.out.is_empty();
            inner.out.clear();
            let reading = !inner.closing;
            inner.closing = true;
            inner.lost += 1;
            (writing, reading)
        };
        if writing {
            this.unwatch(py, WRITE)?;
        }
        if reading {
            this.unwatch(py, READ)?;
        }
        Self::lose(slf, error)
    }

    fn protocol(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let protocol = lock(&self.inner).protocol.as_ref().map(|protocol| protocol.clone_ref(py));
        protocol.ok_or_else(|| PyRuntimeError::new_err("the connection is lost"))
    }

    fn socket(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        lock(&self.inner).sock.as_ref().map(|sock| sock.clone_ref(py))
    }

    /// The end of what we write, once nothing waits.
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
    /// The arguments behind `context` are for `__init__` of the subclass.
    #[new]
    #[pyo3(signature = (core, sock, context, *_rest))]
    fn new(core: Py<LoopCore>, sock: Bound<'_, PyAny>, context: Option<Py<PyAny>>, _rest: &Bound<'_, PyTuple>) -> PyResult<Self> {
        let fd: i32 = sock.call_method0(intern!(sock.py(), "fileno"))?.extract()?;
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
            lost: 0,
        };
        Ok(Self { core, context, inner: Mutex::new(inner) })
    }

    /// `stream` is None unless the data may go to a `StreamReader` from here.
    fn _set_protocol(&self, protocol: Py<PyAny>, buffered: bool, stream: Option<Py<PyTuple>>) {
        let takes = match stream {
            _ if buffered => Takes::Buffered,
            Some(originals) => Takes::Stream(originals),
            None => Takes::Data,
        };
        let old = {
            let mut inner = lock(&self.inner);
            (std::mem::replace(&mut inner.takes, takes), inner.protocol.replace(protocol))
        };
        drop(old);
    }

    fn get_protocol(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        lock(&self.inner).protocol.as_ref().map(|protocol| protocol.clone_ref(py))
    }

    fn is_closing(&self) -> bool {
        lock(&self.inner).closing
    }

    fn is_reading(&self) -> bool {
        let inner = lock(&self.inner);
        !inner.closing && !inner.paused
    }

    fn _start_reading(slf: &Bound<'_, Self>) -> PyResult<()> {
        if slf.get().is_reading() {
            Self::watch(slf, READ)?;
        }
        Ok(())
    }

    fn pause_reading(&self, py: Python<'_>) -> PyResult<()> {
        {
            let mut inner = lock(&self.inner);
            if inner.closing || inner.paused {
                return Ok(());
            }
            inner.paused = true;
        }
        self.unwatch(py, READ)
    }

    fn resume_reading(slf: &Bound<'_, Self>) -> PyResult<()> {
        {
            let mut inner = lock(&slf.get().inner);
            if inner.closing || !inner.paused {
                return Ok(());
            }
            inner.paused = false;
        }
        Self::watch(slf, READ)
    }

    fn close(slf: &Bound<'_, Self>) -> PyResult<()> {
        let py = slf.py();
        let this = slf.get();
        let drained = {
            let mut inner = lock(&this.inner);
            if inner.closing {
                return Ok(());
            }
            inner.closing = true;
            let drained = inner.out.is_empty();
            if drained {
                inner.lost += 1;
            }
            drained
        };
        this.unwatch(py, READ)?;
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

    fn write_eof(&self, py: Python<'_>) -> PyResult<()> {
        let now = {
            let mut inner = lock(&self.inner);
            if inner.closing || inner.eof {
                return Ok(());
            }
            inner.eof = true;
            inner.out.is_empty()
        };
        if now { self.shut(py) } else { Ok(()) }
    }

    fn can_write_eof(&self) -> bool {
        true
    }

    fn _set_empty_waiter(&self, waiter: Option<Py<PyAny>>) {
        let old = std::mem::replace(&mut lock(&self.inner).drained, waiter);
        drop(old);
    }

    #[getter(_empty_waiter)]
    fn private_empty_waiter(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        lock(&self.inner).drained.as_ref().map(|waiter| waiter.clone_ref(py))
    }

    fn get_write_buffer_size(&self) -> usize {
        lock(&self.inner).out.len()
    }

    fn get_write_buffer_limits(&self) -> (usize, usize) {
        let inner = lock(&self.inner);
        (inner.low, inner.high)
    }

    fn _set_limits(slf: &Bound<'_, Self>, high: usize, low: usize) -> PyResult<()> {
        {
            let mut inner = lock(&slf.get().inner);
            (inner.high, inner.low) = (high, low);
        }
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

    /// `connection_lost` is over: nothing is held any more.
    fn _release(&self) {
        let held = {
            let mut inner = lock(&self.inner);
            inner.fd = -1;
            (inner.sock.take(), inner.protocol.take(), inner.drained.take(), std::mem::replace(&mut inner.takes, Takes::Data))
        };
        drop(held);
    }

    #[getter(_sock)]
    fn private_sock(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.socket(py)
    }

    #[getter(_sock_fd)]
    fn private_fd(&self) -> i32 {
        lock(&self.inner).fd
    }

    #[getter(_protocol_paused)]
    fn private_protocol_paused(&self) -> bool {
        lock(&self.inner).protocol_paused
    }

    #[getter(_loop)]
    fn private_loop(&self, py: Python<'_>) -> Py<LoopCore> {
        self.core.clone_ref(py)
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.core)?;
        visit.call(&self.context)?;
        let Ok(inner) = self.inner.try_lock() else {
            return Ok(());
        };
        visit.call(&inner.sock)?;
        visit.call(&inner.drained)?;
        visit.call(&inner.protocol)
    }

    fn __clear__(&self) {
        self._release();
    }
}
