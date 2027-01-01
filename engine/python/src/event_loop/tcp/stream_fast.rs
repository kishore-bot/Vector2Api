//! SIMD `memchr`/`memmem`-backed `StreamReader` awaitables (`readline`,
//! `readuntil`, `read`, `readexactly`) in Rust with direct `am_send` & watched dict cache.

use pyo3::exceptions::{PyStopIteration, PyValueError};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyDict};

use super::super::gil::drop_py;
use super::super::{LoopCore, current_core_ptr};
use super::stream::{dict_get, dict_of, dict_peek, dict_set};
use super::stream_cache::ReaderTable;
use super::watch::set_watched_item;
use super::stream_view::{ReaderView, StepOut, asyncio_exc, discard_front, extract_seps, find_earliest, stop_with, take_front};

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
    reader: Option<Py<PyAny>>,
    rdict: Option<Py<PyDict>>,
    kind: ReadKind,
    waiting: bool,
    done: bool,
}

#[cold]
#[inline(never)]
fn evict_slot(py: Python<'_>, core_ptr: usize, rdict_ptr: usize) {
    // SAFETY: `core_ptr` is the live `LoopCore` on this thread's stack during `step_with_cache`.
    let core_b = unsafe { Bound::from_borrowed_ptr(py, core_ptr as *mut ffi::PyObject).cast_into_unchecked::<LoopCore>() };
    let evicted = core_b.get().local.with(py, |state| state.readers.evict(rdict_ptr));
    if let Some(slot) = evicted {
        slot.dispose(py);
    }
}

impl StreamReadOp {
    #[inline]
    fn finish(&mut self, py: Python<'_>) {
        self.done = true;
        if let Some(d) = self.rdict.take() {
            drop_py(py, d);
        }
        if let Some(r) = self.reader.take() {
            drop_py(py, r);
        }
    }

    fn clear_waiter_slow(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) {
        if self.waiting {
            self.waiting = false;
            let name = intern!(py, "_waiter");
            if let Ok(Some(cur)) = dict_peek(rdict, name)
                && cur.is_none()
            {
                return;
            }
            let _ = dict_set(rdict, reader, name, &py.None().into_bound(py));
        }
    }

    fn step_line(&mut self, py: Python<'_>, view: &ReaderView<'_, '_>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<StepOut> {
        let slice = unsafe { buffer.as_bytes() };
        if slice.is_empty() && !eof {
            return view.start_wait(&mut self.waiting, &mut self.done, py, "readuntil");
        }
        let limit = view.limit(py)?;
        if let Some(pos) = memchr::memchr(b'\n', slice) {
            let end = pos + 1;
            if pos > limit {
                discard_front(buffer, end)?;
                view.maybe_resume(py, buffer.len(), limit)?;
                self.finish(py);
                return Err(PyValueError::new_err("Separator is found, but chunk is longer than limit"));
            }
            let out = take_front(buffer, end)?;
            view.maybe_resume(py, buffer.len(), limit)?;
            self.finish(py);
            return Ok(StepOut::Return(out));
        }
        if slice.len() > limit {
            buffer.resize(0)?;
            view.maybe_resume(py, 0, limit)?;
            self.finish(py);
            return Err(PyValueError::new_err("Separator is not found, and chunk exceed the limit"));
        }
        if eof {
            let out = PyBytes::new(py, slice).unbind().into_any();
            buffer.resize(0)?;
            self.finish(py);
            return Ok(StepOut::Return(out));
        }
        view.start_wait(&mut self.waiting, &mut self.done, py, "readuntil")
    }

    #[inline(never)]
    fn step_until(&mut self, py: Python<'_>, view: &ReaderView<'_, '_>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<StepOut> {
        let ReadKind::Until { seps, min_len, max_len, offset } = &mut self.kind else { unreachable!() };
        let slice = unsafe { buffer.as_bytes() };
        let buflen = slice.len();
        if buflen.saturating_sub(*offset) >= *min_len {
            let limit = view.limit(py)?;
            if let Some((rel_start, rel_end)) = find_earliest(&slice[*offset..], seps) {
                let match_start = *offset + rel_start;
                let match_end = *offset + rel_end;
                if match_start > limit {
                    self.finish(py);
                    let cls = asyncio_exc(py, "LimitOverrunError")?;
                    return Err(PyErr::from_value(cls.bind(py).call1(("Separator is found, but chunk is longer than limit", match_start))?));
                }
                let out = take_front(buffer, match_end)?;
                view.maybe_resume(py, buffer.len(), limit)?;
                self.finish(py);
                return Ok(StepOut::Return(out));
            }
            let next_offset = buflen.saturating_add(1).saturating_sub(*max_len);
            if next_offset > limit {
                self.finish(py);
                let cls = asyncio_exc(py, "LimitOverrunError")?;
                return Err(PyErr::from_value(cls.bind(py).call1(("Separator is not found, and chunk exceed the limit", next_offset))?));
            }
            *offset = next_offset;
        }
        if eof {
            let out = PyBytes::new(py, slice).unbind().into_any();
            buffer.resize(0)?;
            self.finish(py);
            let cls = asyncio_exc(py, "IncompleteReadError")?;
            return Err(PyErr::from_value(cls.bind(py).call1((out, py.None()))?));
        }
        view.start_wait(&mut self.waiting, &mut self.done, py, "readuntil")
    }

    fn step_read(&mut self, py: Python<'_>, view: &ReaderView<'_, '_>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<StepOut> {
        match &mut self.kind {
            ReadKind::Read(n) => {
                let n = *n;
                if n == 0 {
                    self.finish(py);
                    return Ok(StepOut::Return(PyBytes::new(py, &[]).unbind().into_any()));
                }
                if n < 0 {
                    self.kind = ReadKind::ReadAll(Vec::new());
                    return self.step_read(py, view, buffer, eof);
                }
                let want = n as usize;
                if buffer.len() == 0 && !eof {
                    return view.start_wait(&mut self.waiting, &mut self.done, py, "read");
                }
                let limit = view.limit(py)?;
                let count = buffer.len().min(want);
                let out = take_front(buffer, count)?;
                view.maybe_resume(py, buffer.len(), limit)?;
                self.finish(py);
                Ok(StepOut::Return(out))
            }
            ReadKind::ReadAll(acc) => {
                if buffer.len() > 0 {
                    let limit = view.limit(py)?;
                    // SAFETY: GIL is held and no Python code runs while copying from `buffer`.
                    acc.extend_from_slice(unsafe { buffer.as_bytes() });
                    buffer.resize(0)?;
                    view.maybe_resume(py, 0, limit)?;
                }
                if eof {
                    let out = PyBytes::new(py, acc).unbind().into_any();
                    acc.clear();
                    self.finish(py);
                    return Ok(StepOut::Return(out));
                }
                view.start_wait(&mut self.waiting, &mut self.done, py, "read")
            }
            _ => unreachable!(),
        }
    }

    fn step_exactly(&mut self, py: Python<'_>, view: &ReaderView<'_, '_>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<StepOut> {
        let ReadKind::Exactly(n) = self.kind else { unreachable!() };
        if n < 0 {
            self.finish(py);
            return Err(PyValueError::new_err("readexactly size can not be less than zero"));
        }
        let n = n as usize;
        if n == 0 {
            self.finish(py);
            return Ok(StepOut::Return(PyBytes::new(py, &[]).unbind().into_any()));
        }
        if buffer.len() < n {
            if eof {
                let partial = PyBytes::new(py, unsafe { buffer.as_bytes() }).unbind().into_any();
                buffer.resize(0)?;
                self.finish(py);
                let cls = asyncio_exc(py, "IncompleteReadError")?;
                return Err(PyErr::from_value(cls.bind(py).call1((partial, n))?));
            }
            return view.start_wait(&mut self.waiting, &mut self.done, py, "readexactly");
        }
        let limit = view.limit(py)?;
        let out = take_front(buffer, n)?;
        view.maybe_resume(py, buffer.len(), limit)?;
        self.finish(py);
        Ok(StepOut::Return(out))
    }

    #[inline]
    fn step_dispatch(&mut self, py: Python<'_>, view: &ReaderView<'_, '_>, buffer: &Bound<'_, PyByteArray>, eof: bool) -> PyResult<StepOut> {
        match &self.kind {
            ReadKind::Line => self.step_line(py, view, buffer, eof),
            ReadKind::Until { .. } => self.step_until(py, view, buffer, eof),
            ReadKind::Read(_) | ReadKind::ReadAll(_) => self.step_read(py, view, buffer, eof),
            ReadKind::Exactly(_) => self.step_exactly(py, view, buffer, eof),
            ReadKind::UntilRaw(_) => unreachable!(),
        }
    }

    fn step_send(&mut self, py: Python<'_>) -> PyResult<StepOut> {
        if self.done {
            return Err(PyStopIteration::new_err(()));
        }
        if matches!(self.kind, ReadKind::Exactly(n) if n < 0) {
            self.finish(py);
            return Err(PyValueError::new_err("readexactly size can not be less than zero"));
        }
        if let ReadKind::UntilRaw(sep) = &self.kind {
            let (seps, min_len, max_len) = extract_seps(sep.bind(py)).inspect_err(|_| self.finish(py))?;
            self.kind = ReadKind::Until { seps, min_len, max_len, offset: 0 };
        }
        let Some(reader_ref) = self.reader.as_ref().map(|r| r.clone_ref(py)) else {
            return Err(PyStopIteration::new_err(()));
        };
        let reader = reader_ref.bind(py);
        if self.rdict.is_none() {
            self.rdict = dict_of(reader).map(Bound::unbind);
        }
        let rdict_ref = self.rdict.as_ref().map(|d| d.clone_ref(py));
        let rdict = rdict_ref.as_ref().map(|d| d.bind(py));

        let res = self.step_with_cache(py, reader, rdict);
        if let Some(d) = rdict_ref {
            drop_py(py, d);
        }
        drop_py(py, reader_ref);
        if res.is_err() {
            self.finish(py);
        }
        res
    }

    fn clear_waiter_on_exit(&mut self, py: Python<'_>) {
        if self.waiting
            && let Some(reader_ref) = self.reader.as_ref().map(|r| r.clone_ref(py))
        {
            let reader_b = reader_ref.bind(py);
            if self.rdict.is_none() {
                self.rdict = dict_of(reader_b).map(Bound::unbind);
            }
            let rdict_ref = self.rdict.as_ref().map(|d| d.clone_ref(py));
            self.clear_waiter_slow(py, reader_b, rdict_ref.as_ref().map(|d| d.bind(py)));
            if let Some(d) = rdict_ref {
                drop_py(py, d);
            }
            drop_py(py, reader_ref);
        }
    }

    fn step_with_cache(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<StepOut> {
        let core_ptr = current_core_ptr();
        if core_ptr != 0
            && let Some(rdict) = rdict
        {
            // SAFETY: `ACTIVE_CORE` thread-local is set only by `ActiveCoreGuard` on this OS thread
            // for the live `LoopCore` frame on its call stack.
            let core_b = unsafe { Bound::from_borrowed_ptr(py, core_ptr as *mut ffi::PyObject).cast_into_unchecked::<LoopCore>() };
            let core = core_b.get();
            if let Some(cached) = ReaderTable::fetch(core, py, reader, rdict, core_ptr, None)? {
                let buffer_ref = cached.buffer;
                let waiter_ref = cached.waiter;
                let waiter_is_none = waiter_ref.is_none();
                let limit = cached.limit;
                let paused = cached.paused;
                let eof = cached.eof;
                let has_exception = cached.has_exception;
                let loop_is_core = cached.loop_is_core;
                if self.waiting {
                    self.waiting = false;
                    if waiter_ref.is_some() {
                        if let Err(err) = set_watched_item(rdict, intern!(py, "_waiter"), &py.None().into_bound(py)) {
                            if let Some(w) = waiter_ref {
                                drop_py(py, w);
                            }
                            drop_py(py, buffer_ref);
                            return Err(err);
                        }
                        drop(core.local.with(py, |state| state.readers.set_waiter(rdict, None)));
                    }
                }
                if let Some(w) = waiter_ref {
                    drop_py(py, w);
                }
                if has_exception {
                    drop_py(py, buffer_ref);
                    let exc = dict_get(Some(rdict), reader, intern!(py, "_exception"))?;
                    if !exc.is_none() {
                        evict_slot(py, core_ptr, rdict.as_ptr() as usize);
                        return Err(PyErr::from_value(exc));
                    }
                    return self.step_fallback(py, reader, Some(rdict));
                }
                let view = ReaderView {
                    reader,
                    rdict: Some(rdict),
                    core: loop_is_core.then_some(core_b),
                    limit: Some(limit),
                    paused: Some(paused),
                    waiter_is_none,
                };
                let res = self.step_dispatch(py, &view, buffer_ref.bind(py), eof);
                let empty = buffer_ref.bind(py).len() == 0;
                drop_py(py, buffer_ref);
                if (eof && empty) || res.is_err() {
                    evict_slot(py, core_ptr, rdict.as_ptr() as usize);
                }
                return res;
            }
        }
        self.clear_waiter_slow(py, reader, rdict);
        self.step_fallback(py, reader, rdict)
    }

    fn step_fallback(&mut self, py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<StepOut> {
        let exc = dict_get(rdict, reader, intern!(py, "_exception"))?;
        if !exc.is_none() {
            return Err(PyErr::from_value(exc));
        }
        let held = dict_get(rdict, reader, intern!(py, "_buffer"))?;
        let buffer = held.cast_exact::<PyByteArray>()?;
        let eof = dict_get(rdict, reader, intern!(py, "_eof"))?.is_truthy()?;
        let view = ReaderView { reader, rdict, core: None, limit: None, paused: None, waiter_is_none: false };
        self.step_dispatch(py, &view, buffer, eof)
    }

    #[inline]
    fn step_py(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.step_send(py)? {
            StepOut::Next(waiter) => Ok(waiter),
            StepOut::Return(val) => Err(stop_with(py, val)),
        }
    }
}

pub(in crate::event_loop) unsafe extern "C" fn am_send(
    slf: *mut ffi::PyObject,
    _arg: *mut ffi::PyObject,
    result: *mut *mut ffi::PyObject,
) -> ffi::PySendResult {
    // SAFETY: CPython holds GIL when calling `am_send` on `StreamReadOp`.
    let py = unsafe { Python::assume_attached() };
    let cell = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<StreamReadOp>() };
    let outcome = cell.borrow_mut().step_send(py);
    match outcome {
        Ok(StepOut::Return(val)) => {
            unsafe { *result = val.into_ptr() };
            ffi::PySendResult::PYGEN_RETURN
        }
        Ok(StepOut::Next(waiter)) => {
            unsafe { *result = waiter.into_ptr() };
            ffi::PySendResult::PYGEN_NEXT
        }
        Err(err) => {
            err.restore(py);
            unsafe { *result = std::ptr::null_mut() };
            ffi::PySendResult::PYGEN_ERROR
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
        self.step_py(py)
    }

    #[pyo3(signature = (_value = None))]
    fn send(&mut self, py: Python<'_>, _value: Option<Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        self.step_py(py)
    }

    #[pyo3(signature = (typ, val = None, tb = None))]
    fn throw(&mut self, py: Python<'_>, typ: Bound<'_, PyAny>, val: Option<Bound<'_, PyAny>>, tb: Option<Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        self.clear_waiter_on_exit(py);
        self.finish(py);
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
        self.clear_waiter_on_exit(py);
        self.finish(py);
    }

    fn __traverse__(&self, visit: pyo3::gc::PyVisit<'_>) -> Result<(), pyo3::gc::PyTraverseError> {
        visit.call(&self.reader)?;
        visit.call(&self.rdict)?;
        if let ReadKind::UntilRaw(sep) = &self.kind {
            visit.call(sep)?;
        }
        Ok(())
    }

    fn __clear__(&mut self, py: Python<'_>) {
        self.waiting = false;
        self.done = true;
        if let Some(d) = self.rdict.take() {
            drop_py(py, d);
        }
        if let Some(r) = self.reader.take() {
            drop_py(py, r);
        }
        if let ReadKind::UntilRaw(sep) = std::mem::replace(&mut self.kind, ReadKind::Line) {
            drop_py(py, sep);
        }
    }
}

impl Drop for StreamReadOp {
    fn drop(&mut self) {
        if self.reader.is_none() && self.rdict.is_none() {
            return;
        }
        // SAFETY: PyO3 drops `#[pyclass]` values with GIL held.
        let py = unsafe { Python::assume_attached() };
        self.clear_waiter_on_exit(py);
        self.finish(py);
    }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readline(reader: Py<PyAny>) -> StreamReadOp {
    StreamReadOp { reader: Some(reader), rdict: None, kind: ReadKind::Line, waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readuntil(reader: Py<PyAny>, separator: Py<PyAny>) -> StreamReadOp {
    StreamReadOp { reader: Some(reader), rdict: None, kind: ReadKind::UntilRaw(separator), waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_read(reader: Py<PyAny>, n: isize) -> StreamReadOp {
    StreamReadOp { reader: Some(reader), rdict: None, kind: ReadKind::Read(n), waiting: false, done: false }
}

#[pyfunction]
pub(in crate::event_loop) fn fast_readexactly(reader: Py<PyAny>, n: isize) -> StreamReadOp {
    StreamReadOp { reader: Some(reader), rdict: None, kind: ReadKind::Exactly(n), waiting: false, done: false }
}
