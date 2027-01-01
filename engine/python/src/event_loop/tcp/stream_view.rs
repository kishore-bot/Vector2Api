//! Helper view and buffer primitives for `StreamReadOp`.

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyInt, PyTuple};

use super::super::LoopCore;
use super::stream::{dict_get, dict_set};
use super::stream_cache::set_watched_item;

pub(super) enum StepOut {
    Next(Py<PyAny>),
    Return(Py<PyAny>),
}

pub(super) struct ReaderView<'a, 'py> {
    pub(super) reader: &'a Bound<'py, PyAny>,
    pub(super) rdict: Option<&'a Bound<'py, PyDict>>,
    pub(super) core: Option<Bound<'py, LoopCore>>,
    pub(super) limit: Option<usize>,
    pub(super) paused: Option<bool>,
    pub(super) waiter_is_none: bool,
}

#[inline]
pub(super) fn stop_with(py: Python<'_>, value: Py<PyAny>) -> PyErr {
    // SAFETY: `value` is a `PyBytes` (not a tuple or None).
    unsafe { ffi::PyErr_SetObject(ffi::PyExc_StopIteration, value.as_ptr()) };
    PyErr::fetch(py)
}

#[cold]
#[inline(never)]
pub(super) fn asyncio_exc(py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
    static EXCS: PyOnceLock<(Py<PyAny>, Py<PyAny>)> = PyOnceLock::new();
    let (incomplete, overrun) = EXCS.get_or_try_init(py, || -> PyResult<_> {
        let mod_ = py.import("asyncio.exceptions")?;
        Ok((mod_.getattr("IncompleteReadError")?.unbind(), mod_.getattr("LimitOverrunError")?.unbind()))
    })?;
    Ok(if name == "IncompleteReadError" { incomplete.clone_ref(py) } else { overrun.clone_ref(py) })
}

#[inline]
pub(super) fn take_front(buffer: &Bound<'_, PyByteArray>, count: usize) -> PyResult<Py<PyAny>> {
    let py = buffer.py();
    // SAFETY: GIL is held and no Python code runs while reading `buffer`.
    let slice = unsafe { buffer.as_bytes() };
    if count == slice.len() && count >= 1024 {
        static TAKE_BYTES: PyOnceLock<Option<Py<PyAny>>> = PyOnceLock::new();
        let method = TAKE_BYTES.get_or_init(py, || {
            py.get_type::<PyByteArray>()
                .getattr(intern!(py, "take_bytes"))
                .ok()
                .map(Bound::unbind)
        });
        if let Some(take_bytes) = method {
            let mut self_arg = [buffer.as_ptr()];
            // SAFETY: `buffer` is an exact `PyByteArray`, `take_bytes` is its unbound method descriptor, GIL is held.
            let out = unsafe {
                ffi::PyObject_Vectorcall(take_bytes.as_ptr(), self_arg.as_mut_ptr(), 1, std::ptr::null_mut())
            };
            return unsafe { Bound::from_owned_ptr_or_err(py, out) }.map(Bound::unbind);
        }
    }
    let out = PyBytes::new(py, &slice[..count]).unbind().into_any();
    let rem = slice.len() - count;
    if rem > 0 {
        // SAFETY: `buffer` holds `slice.len()` bytes; shifting remainder to index 0.
        unsafe { std::ptr::copy(buffer.data().add(count), buffer.data(), rem) };
    }
    buffer.resize(rem)?;
    Ok(out)
}

pub(super) fn discard_front(buffer: &Bound<'_, PyByteArray>, count: usize) -> PyResult<()> {
    let len = buffer.len();
    let rem = len - count;
    if rem > 0 {
        unsafe { std::ptr::copy(buffer.data().add(count), buffer.data(), rem) };
    }
    buffer.resize(rem)
}

pub(super) fn find_earliest(haystack: &[u8], seps: &[Vec<u8>]) -> Option<(usize, usize)> {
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

#[cold]
#[inline(never)]
pub(super) fn extract_seps(separator: &Bound<'_, PyAny>) -> PyResult<(Vec<Vec<u8>>, usize, usize)> {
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
pub(super) fn limit_of(py: Python<'_>, reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<usize> {
    let limit_obj = dict_get(rdict, reader, intern!(py, "_limit"))?;
    if let Ok(int) = limit_obj.cast_exact::<PyInt>() {
        return Ok(int.extract().unwrap_or(usize::MAX));
    }
    let f: f64 = limit_obj.extract()?;
    Ok(if f.is_nan() || f < 0.0 { 0 } else { f.floor().min(usize::MAX as f64) as usize })
}

impl<'a, 'py> ReaderView<'a, 'py> {
    #[inline]
    pub(super) fn limit(&self, py: Python<'py>) -> PyResult<usize> {
        if let Some(l) = self.limit { Ok(l) } else { limit_of(py, self.reader, self.rdict) }
    }

    #[inline]
    pub(super) fn maybe_resume(&self, py: Python<'py>, buf_len: usize, limit: usize) -> PyResult<()> {
        if buf_len > limit || self.paused == Some(false) {
            return Ok(());
        }
        self.resume_reading_slow(py)
    }

    #[cold]
    #[inline(never)]
    fn resume_reading_slow(&self, py: Python<'py>) -> PyResult<()> {
        let paused_key = intern!(py, "_paused");
        if self.paused == Some(true) || dict_get(self.rdict, self.reader, paused_key)?.is_truthy()? {
            if let (Some(rdict), Some(core)) = (self.rdict, &self.core) {
                set_watched_item(rdict, paused_key, &PyBool::new(py, false).to_owned().into_any())?;
                core.get().local.with(py, |state| state.readers.set_paused(rdict, false));
            } else {
                dict_set(self.rdict, self.reader, paused_key, &PyBool::new(py, false).to_owned().into_any())?;
            }
            dict_get(self.rdict, self.reader, intern!(py, "_transport"))?.call_method0(intern!(py, "resume_reading"))?;
        }
        Ok(())
    }

    pub(super) fn start_wait(&self, waiting: &mut bool, done: &mut bool, py: Python<'py>, name: &str) -> PyResult<StepOut> {
        let waiter_key = intern!(py, "_waiter");
        if !self.waiter_is_none && !dict_get(self.rdict, self.reader, waiter_key)?.is_none() {
            *done = true;
            return Err(PyRuntimeError::new_err(format!(
                "{name}() called while another coroutine is already waiting for incoming data"
            )));
        }
        if self.paused != Some(false) {
            self.resume_reading_slow(py)?;
        }
        let waiter = if let Some(core) = &self.core {
            LoopCore::create_future(core)?
        } else {
            let loop_obj = dict_get(self.rdict, self.reader, intern!(py, "_loop"))?;
            if let Ok(core) = loop_obj.cast::<LoopCore>() {
                LoopCore::create_future(core)?
            } else {
                loop_obj.call_method0(intern!(py, "create_future"))?.unbind()
            }
        };
        let waiter_b = waiter.bind(py);
        waiter_b.setattr(intern!(py, "_asyncio_future_blocking"), true)?;
        if let (Some(rdict), Some(core)) = (self.rdict, &self.core) {
            set_watched_item(rdict, waiter_key, waiter_b)?;
            core.get().local.with(py, |state| state.readers.set_waiter(py, rdict, Some(waiter.clone_ref(py))));
        } else {
            dict_set(self.rdict, self.reader, waiter_key, waiter_b)?;
        }
        *waiting = true;
        Ok(StepOut::Next(waiter))
    }
}
