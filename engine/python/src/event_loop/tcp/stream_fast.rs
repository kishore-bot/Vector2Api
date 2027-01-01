//! SIMD `memchr`/`memmem`-backed `StreamReader` awaitables (`readline`,
//! `readuntil`, `read`, `readexactly`) in Rust.

use pyo3::exceptions::{PyRuntimeError, PyStopIteration, PyValueError};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyInt, PyTuple};

use super::super::LoopCore;
use super::super::gil::drop_py;
use super::stream::{dict_get, dict_of, dict_peek, dict_set};

enum ReadKind {
    Line,
    UntilRaw(Py<PyAny>),
    Until { seps: Vec<Vec<u8>>, min_len: usize, max_len: usize, offset: usize },
    Read(isize),
    ReadAll(Vec<u8>),
    Exactly(isize),
}

#[pyclass(module = "vector2._engine")]
pub(in crate::event_loop) struct StreamReadOp {
    reader: Py<PyAny>,
    rdict: Option<Py<PyDict>>,
    kind: ReadKind,
    waiting: bool,
    done: bool,
}

#[inline]
fn stop_with(py: Python<'_>, value: Py<PyAny>) -> PyErr {
    // SAFETY: `value` is a `PyBytes` (not a tuple or None), so `PyErr_SetObject`
    // avoids allocating a 1-tuple wrapper around the return value.
    unsafe { ffi::PyErr_SetObject(ffi::PyExc_StopIteration, value.as_ptr()) };
    PyErr::fetch(py)
}

fn asyncio_exc(py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
    static EXCS: PyOnceLock<(Py<PyAny>, Py<PyAny>)> = PyOnceLock::new();
    let (incomplete, overrun) = EXCS.get_or_try_init(py, || -> PyResult<_> {
        let mod_ = py.import("asyncio.exceptions")?;
        Ok((mod_.getattr("IncompleteReadError")?.unbind(), mod_.getattr("LimitOverrunError")?.unbind()))
    })?;
    Ok(if name == "IncompleteReadError" { incomplete.clone_ref(py) } else { overrun.clone_ref(py) })
}

fn take_front(buffer: &Bound<'_, PyByteArray>, count: usize) -> PyResult<Py<PyAny>> {
    let py = buffer.py();
    // SAFETY: GIL is held and no Python code runs while reading `buffer`.
    let slice = unsafe { buffer.as_bytes() };
    let out = PyBytes::new(py, &slice[..count]).unbind().into_any();
    let rem = slice.len() - count;
    if rem > 0 {
        // SAFETY: `buffer` holds `slice.len()` bytes; shifting remainder to index 0.
        unsafe { std::ptr::copy(buffer.data().add(count), buffer.data(), rem) };
    }
    buffer.resize(rem)?;
    Ok(out)
}

fn discard_front(buffer: &Bound<'_, PyByteArray>, count: usize) -> PyResult<()> {
    let len = buffer.len();
    let rem = len - count;
    if rem > 0 {
        // SAFETY: `buffer` holds `len` bytes.
        unsafe { std::ptr::copy(buffer.data().add(count), buffer.data(), rem) };
    }
    buffer.resize(rem)
}

fn find_earliest(haystack: &[u8], seps: &[Vec<u8>]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in seps {
        let pos = if sep.len() == 1 { memchr::memchr(sep[0], haystack) } else { memchr::memmem::find(haystack, sep) };
        if let Some(at) = pos {
            let end = at + sep.len();
            if best.is_none_or(|(_, best_end)| end < best_end) {
                best = Some((at, end));
            }
        }
    }
    best
}

fn extract_seps(separator: &Bound<'_, PyAny>) -> PyResult<(Vec<Vec<u8>>, usize, usize)> {
    let mut seps = if let Ok(tuple) = separator.cast::<PyTuple>() {
        let mut list = Vec::with_capacity(tuple.len());
        for item in tuple.iter() {
            list.push(item.extract::<Vec<u8>>()?);
        }
        list.sort_by_key(Vec::len);
        list
    } else {
        vec![separator.extract::<Vec<u8>>()?]
    };
    if seps.is_empty() {
        return Err(PyValueError::new_err("Separator should contain at least one element"));
    }
    let min_len = seps[0].len();
    let max_len = seps[seps.len() - 1].len();
    if min_len == 0 {
        return Err(PyValueError::new_err("Separator should be at least one-byte string"));
    }
    seps.dedup();
    Ok((seps, min_len, max_len))
}

#[inline]
fn limit_of(py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<usize> {
    let limit_obj = dict_get(rdict, reader, intern!(py, "_limit"))?;
    if let Ok(int) = limit_obj.cast_exact::<PyInt>() {
        return Ok(int.extract().unwrap_or(usize::MAX));
    }
    let f: f64 = limit_obj.extract()?;
    Ok(if f.is_nan() || f < 0.0 { 0 } else { f.floor().min(usize::MAX as f64) as usize })
}

impl StreamReadOp {
    fn clear_waiter(&mut self, py: Python<'_>, rdict: Option<&Bound<'_, PyDict>>) {
        if self.waiting {
            self.waiting = false;
            let reader = self.reader.bind(py);
            let name = intern!(py, "_waiter");
            if let Ok(Some(cur)) = dict_peek(rdict, name)
                && cur.is_none()
            {
                return;
            }
            let _ = dict_set(rdict, reader, name, &py.None().into_bound(py));
        }
    }

    #[inline]
    fn maybe_resume(py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, buf_len: usize, limit: usize) -> PyResult<()> {
        let paused_key = intern!(py, "_paused");
        if buf_len <= limit && dict_get(rdict, reader, paused_key)?.is_truthy()? {
            dict_set(rdict, reader, paused_key, &PyBool::new(py, false).to_owned().into_any())?;
            dict_get(rdict, reader, intern!(py, "_transport"))?.call_method0(intern!(py, "resume_reading"))?;
        }
        Ok(())
    }

    fn start_wait(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, name: &str) -> PyResult<Py<PyAny>> {
        let waiter_key = intern!(py, "_waiter");
        if !dict_get(rdict, reader, waiter_key)?.is_none() {
            self.done = true;
            return Err(PyRuntimeError::new_err(format!(
                "{name}() called while another coroutine is already waiting for incoming data"
            )));
        }
        let paused_key = intern!(py, "_paused");
        if dict_get(rdict, reader, paused_key)?.is_truthy()? {
            dict_set(rdict, reader, paused_key, &PyBool::new(py, false).to_owned().into_any())?;
            dict_get(rdict, reader, intern!(py, "_transport"))?.call_method0(intern!(py, "resume_reading"))?;
        }
        let loop_obj = dict_get(rdict, reader, intern!(py, "_loop"))?;
        let waiter = if let Ok(core) = loop_obj.cast::<LoopCore>() {
            LoopCore::create_future(core)?
        } else {
            loop_obj.call_method0(intern!(py, "create_future"))?.unbind()
        };
        let waiter_bound = waiter.bind(py);
        waiter_bound.setattr(intern!(py, "_asyncio_future_blocking"), true)?;
        dict_set(rdict, reader, waiter_key, waiter_bound)?;
        self.waiting = true;
        Ok(waiter)
    }

    fn step_line(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<Py<PyAny>> {
        let slice = unsafe { buffer.as_bytes() };
        if slice.is_empty() && !eof {
            return self.start_wait(py, reader, rdict, "readuntil");
        }
        let limit = limit_of(py, reader, rdict)?;
        if let Some(pos) = memchr::memchr(b'\n', slice) {
            let end = pos + 1;
            if pos > limit {
                discard_front(buffer, end)?;
                Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
                self.done = true;
                return Err(PyValueError::new_err("Separator is found, but chunk is longer than limit"));
            }
            let out = take_front(buffer, end)?;
            Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
            self.done = true;
            return Err(stop_with(py, out));
        }
        if slice.len() > limit {
            buffer.resize(0)?;
            Self::maybe_resume(py, reader, rdict, 0, limit)?;
            self.done = true;
            return Err(PyValueError::new_err("Separator is not found, and chunk exceed the limit"));
        }
        if eof {
            let out = PyBytes::new(py, slice).unbind().into_any();
            buffer.resize(0)?;
            self.done = true;
            return Err(stop_with(py, out));
        }
        self.start_wait(py, reader, rdict, "readuntil")
    }

    fn step_until(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<Py<PyAny>> {
        let ReadKind::Until { seps, min_len, max_len, offset } = &mut self.kind else {
            unreachable!();
        };
        let slice = unsafe { buffer.as_bytes() };
        let buflen = slice.len();
        if buflen.saturating_sub(*offset) >= *min_len {
            let limit = limit_of(py, reader, rdict)?;
            if let Some((rel_start, rel_end)) = find_earliest(&slice[*offset..], seps) {
                let match_start = *offset + rel_start;
                let match_end = *offset + rel_end;
                if match_start > limit {
                    self.done = true;
                    let cls = asyncio_exc(py, "LimitOverrunError")?;
                    return Err(PyErr::from_value(cls.bind(py).call1(("Separator is found, but chunk is longer than limit", match_start))?));
                }
                let out = take_front(buffer, match_end)?;
                Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
                self.done = true;
                return Err(stop_with(py, out));
            }
            let next_offset = buflen.saturating_add(1).saturating_sub(*max_len);
            if next_offset > limit {
                self.done = true;
                let cls = asyncio_exc(py, "LimitOverrunError")?;
                return Err(PyErr::from_value(cls.bind(py).call1(("Separator is not found, and chunk exceed the limit", next_offset))?));
            }
            *offset = next_offset;
        }
        if eof {
            let out = PyBytes::new(py, slice).unbind().into_any();
            buffer.resize(0)?;
            self.done = true;
            let cls = asyncio_exc(py, "IncompleteReadError")?;
            return Err(PyErr::from_value(cls.bind(py).call1((out, py.None()))?));
        }
        self.start_wait(py, reader, rdict, "readuntil")
    }

    fn step_read(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<Py<PyAny>> {
        match &mut self.kind {
            ReadKind::Read(n) => {
                let n = *n;
                if n == 0 {
                    self.done = true;
                    return Err(stop_with(py, PyBytes::new(py, &[]).unbind().into_any()));
                }
                if n < 0 {
                    self.kind = ReadKind::ReadAll(Vec::new());
                    return self.step_read(py, reader, rdict, buffer, eof);
                }
                let want = n as usize;
                if buffer.len() == 0 && !eof {
                    return self.start_wait(py, reader, rdict, "read");
                }
                let limit = limit_of(py, reader, rdict)?;
                let count = buffer.len().min(want);
                let out = take_front(buffer, count)?;
                Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
                self.done = true;
                Err(stop_with(py, out))
            }
            ReadKind::ReadAll(acc) => {
                if buffer.len() > 0 {
                    let limit = limit_of(py, reader, rdict)?;
                    while buffer.len() > 0 {
                        let take = buffer.len().min(limit.max(1));
                        let slice = unsafe { buffer.as_bytes() };
                        acc.extend_from_slice(&slice[..take]);
                        discard_front(buffer, take)?;
                        Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
                    }
                }
                if eof {
                    let out = PyBytes::new(py, acc).unbind().into_any();
                    acc.clear();
                    self.done = true;
                    return Err(stop_with(py, out));
                }
                self.start_wait(py, reader, rdict, "read")
            }
            _ => unreachable!(),
        }
    }

    fn step_exactly(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<Py<PyAny>> {
        let ReadKind::Exactly(n) = self.kind else { unreachable!() };
        if n < 0 {
            self.done = true;
            return Err(PyValueError::new_err("readexactly size can not be less than zero"));
        }
        let n = n as usize;
        if n == 0 {
            self.done = true;
            return Err(stop_with(py, PyBytes::new(py, &[]).unbind().into_any()));
        }
        if buffer.len() < n {
            if eof {
                let partial = PyBytes::new(py, unsafe { buffer.as_bytes() }).unbind().into_any();
                buffer.resize(0)?;
                self.done = true;
                let cls = asyncio_exc(py, "IncompleteReadError")?;
                return Err(PyErr::from_value(cls.bind(py).call1((partial, n))?));
            }
            return self.start_wait(py, reader, rdict, "readexactly");
        }
        let limit = limit_of(py, reader, rdict)?;
        let out = take_front(buffer, n)?;
        Self::maybe_resume(py, reader, rdict, buffer.len(), limit)?;
        self.done = true;
        Err(stop_with(py, out))
    }

    fn step(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if self.done {
            return Err(PyStopIteration::new_err(()));
        }
        let reader = self.reader.clone_ref(py);
        let reader_b = reader.bind(py);
        if self.rdict.is_none() {
            self.rdict = dict_of(reader_b).map(Bound::unbind);
        }
        let rdict_ref = self.rdict.as_ref().map(|d| d.clone_ref(py));
        let rdict = rdict_ref.as_ref().map(|d| d.bind(py));
        self.clear_waiter(py, rdict);
        let res = self.step_inner(py, reader_b, rdict);
        if let Some(d) = rdict_ref {
            drop_py(py, d);
        }
        drop_py(py, reader);
        res
    }

    fn step_inner(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<Py<PyAny>> {
        if matches!(self.kind, ReadKind::Exactly(n) if n < 0) {
            self.done = true;
            return Err(PyValueError::new_err("readexactly size can not be less than zero"));
        }
        if let ReadKind::UntilRaw(sep) = &self.kind {
            let (seps, min_len, max_len) = extract_seps(sep.bind(py)).inspect_err(|_| self.done = true)?;
            self.kind = ReadKind::Until { seps, min_len, max_len, offset: 0 };
        }
        let exc = dict_get(rdict, reader, intern!(py, "_exception"))?;
        if !exc.is_none() {
            self.done = true;
            return Err(PyErr::from_value(exc));
        }
        let held = dict_get(rdict, reader, intern!(py, "_buffer"))?;
        let buffer = held.cast_exact::<PyByteArray>()?;
        let eof = dict_get(rdict, reader, intern!(py, "_eof"))?.is_truthy()?;
        match &self.kind {
            ReadKind::Line => self.step_line(py, reader, rdict, buffer, eof),
            ReadKind::Until { .. } => self.step_until(py, reader, rdict, buffer, eof),
            ReadKind::Read(_) | ReadKind::ReadAll(_) => self.step_read(py, reader, rdict, buffer, eof),
            ReadKind::Exactly(_) => self.step_exactly(py, reader, rdict, buffer, eof),
            ReadKind::UntilRaw(_) => unreachable!(),
        }
    }
}

#[pymethods]
impl StreamReadOp {
    fn __await__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        self.step(py)
    }

    #[pyo3(signature = (_value = None))]
    fn send(&mut self, py: Python<'_>, _value: Option<Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        self.step(py)
    }

    #[pyo3(signature = (typ, val = None, tb = None))]
    fn throw(&mut self, py: Python<'_>, typ: Bound<'_, PyAny>, val: Option<Bound<'_, PyAny>>, tb: Option<Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        let rdict = dict_of(self.reader.bind(py));
        self.clear_waiter(py, rdict.as_ref());
        self.done = true;
        let err = if let Some(val) = val.filter(|v| !v.is_none()) {
            if val.is_instance_of::<pyo3::exceptions::PyBaseException>() { PyErr::from_value(val) } else { PyErr::from_value(typ.call1((val,))?) }
        } else if typ.is_instance_of::<pyo3::exceptions::PyBaseException>() {
            PyErr::from_value(typ)
        } else {
            PyErr::from_value(typ.call0()?)
        };
        if let Some(tb) = tb.filter(|t| !t.is_none()) {
            unsafe { ffi::PyException_SetTraceback(err.value(py).as_ptr(), tb.as_ptr()) };
        }
        Err(err)
    }

    fn close(&mut self, py: Python<'_>) {
        let rdict = dict_of(self.reader.bind(py));
        self.clear_waiter(py, rdict.as_ref());
        self.done = true;
    }

    fn __traverse__(&self, visit: pyo3::gc::PyVisit<'_>) -> Result<(), pyo3::gc::PyTraverseError> {
        visit.call(&self.reader)?;
        visit.call(&self.rdict)?;
        if let ReadKind::UntilRaw(sep) = &self.kind {
            visit.call(sep)?;
        }
        Ok(())
    }

    fn __clear__(&mut self) {
        self.waiting = false;
        self.done = true;
        self.rdict = None;
    }
}

impl Drop for StreamReadOp {
    fn drop(&mut self) {
        // SAFETY: PyO3 drops `#[pyclass]` values with GIL held.
        let py = unsafe { Python::assume_attached() };
        if self.waiting {
            if self.rdict.is_none() {
                self.rdict = dict_of(self.reader.bind(py)).map(Bound::unbind);
            }
            let rdict_ref = self.rdict.as_ref().map(|d| d.clone_ref(py));
            self.clear_waiter(py, rdict_ref.as_ref().map(|d| d.bind(py)));
            if let Some(d) = rdict_ref {
                drop_py(py, d);
            }
        }
        if let Some(d) = self.rdict.take() {
            drop_py(py, d);
        }
    }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readline(reader: Py<PyAny>) -> StreamReadOp {
    StreamReadOp { reader, rdict: None, kind: ReadKind::Line, waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readuntil(reader: Py<PyAny>, separator: Py<PyAny>) -> StreamReadOp {
    StreamReadOp { reader, rdict: None, kind: ReadKind::UntilRaw(separator), waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_read(reader: Py<PyAny>, n: isize) -> StreamReadOp {
    StreamReadOp { reader, rdict: None, kind: ReadKind::Read(n), waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readexactly(reader: Py<PyAny>, n: isize) -> StreamReadOp {
    StreamReadOp { reader, rdict: None, kind: ReadKind::Exactly(n), waiting: false, done: false }
}
