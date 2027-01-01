//! Fast feed path for unmodified `asyncio.StreamReaderProtocol` + `StreamReader`.

use std::sync::atomic::Ordering;

use pyo3::exceptions::PyNotImplementedError;
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyByteArray, PyDict, PyInt, PyString, PyTuple, PyWeakrefMethods, PyWeakrefReference};

use super::StreamCache;

/// Borrows or materializes an object's `__dict__` once so hot reads/writes avoid
/// `PyObject_GenericGetAttr` / `PyObject_GenericSetAttr` MRO walks.
#[inline]
pub(super) fn dict_of<'py>(obj: &Bound<'py, PyAny>) -> Option<Bound<'py, PyDict>> {
    // SAFETY: `obj` is a valid Python object and GIL is held.
    let ptr = unsafe { ffi::PyObject_GenericGetDict(obj.as_ptr(), std::ptr::null_mut()) };
    if ptr.is_null() {
        unsafe { ffi::PyErr_Clear() };
        return None;
    }
    Some(unsafe { Bound::from_owned_ptr(obj.py(), ptr).cast_into_unchecked::<PyDict>() })
}

#[inline]
pub(super) fn dict_peek<'py>(dict: Option<&Bound<'py, PyDict>>, name: &Bound<'py, PyString>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let Some(dict) = dict else {
        return Ok(None);
    };
    let py = dict.py();
    let mut out = std::ptr::null_mut();
    // SAFETY: `dict` and `name` are valid Python objects and GIL is held.
    let rc = unsafe { ffi::compat::PyDict_GetItemRef(dict.as_ptr(), name.as_ptr(), &raw mut out) };
    if rc > 0 {
        Ok(Some(unsafe { Bound::from_owned_ptr(py, out) }))
    } else if rc == 0 {
        Ok(None)
    } else {
        Err(PyErr::fetch(py))
    }
}

#[inline]
pub(super) fn dict_get<'py>(
    dict: Option<&Bound<'py, PyDict>>,
    obj: &Bound<'py, PyAny>,
    name: &Bound<'py, PyString>,
) -> PyResult<Bound<'py, PyAny>> {
    if let Some(found) = dict_peek(dict, name)? {
        return Ok(found);
    }
    obj.getattr(name)
}

#[inline]
pub(super) fn dict_set(
    dict: Option<&Bound<'_, PyDict>>,
    obj: &Bound<'_, PyAny>,
    name: &Bound<'_, PyString>,
    value: &Bound<'_, PyAny>,
) -> PyResult<()> {
    if let Some(dict) = dict {
        // SAFETY: `dict`, `name`, `value` are valid Python objects and GIL is held.
        if unsafe { ffi::PyDict_SetItem(dict.as_ptr(), name.as_ptr(), value.as_ptr()) } == 0 {
            return Ok(());
        }
        return Err(PyErr::fetch(dict.py()));
    }
    obj.setattr(name, value)
}

#[inline]
fn type_version(obj: &Bound<'_, PyAny>) -> u32 {
    // SAFETY: `obj` is a valid Python object; `ob_type` is non-null.
    unsafe { (*ffi::Py_TYPE(obj.as_ptr())).tp_version_tag }
}

#[inline]
fn no_override(dict: Option<&Bound<'_, PyDict>>, name: &Bound<'_, PyString>) -> PyResult<bool> {
    let Some(dict) = dict else {
        return Ok(true);
    };
    let mut out = std::ptr::null_mut();
    let rc = unsafe { ffi::compat::PyDict_GetItemRef(dict.as_ptr(), name.as_ptr(), &raw mut out) };
    if rc == 0 {
        return Ok(true);
    }
    if rc > 0 {
        unsafe { ffi::Py_DECREF(out) };
        return Ok(false);
    }
    Err(PyErr::fetch(dict.py()))
}

#[inline]
fn tuple_item<'py>(tuple: &Bound<'py, PyTuple>, at: isize) -> Bound<'py, PyAny> {
    // SAFETY: `originals` is a 6-tuple built in `_event_loop.py`.
    unsafe { Bound::from_borrowed_ptr(tuple.py(), ffi::PyTuple_GET_ITEM(tuple.as_ptr(), at)) }
}

/// Feeds `data` straight into `StreamReader._buffer` and wakes `_waiter`.
/// Returns `false` if the stream/protocol was subclassed or monkeypatched.
#[inline]
pub(super) fn feed(protocol: &Bound<'_, PyAny>, cache: &StreamCache, data: &[u8]) -> PyResult<bool> {
    let py = protocol.py();
    let originals = cache.originals.bind(py);
    let pdict = dict_of(protocol);
    if !protocol.get_type().is(tuple_item(originals, 0)) || !no_override(pdict.as_ref(), intern!(py, "data_received"))? {
        return Ok(false);
    }
    let proto_ver = type_version(protocol);
    if proto_ver == 0 || cache.proto_ver.load(Ordering::Relaxed) != proto_ver {
        if !protocol.get_type().getattr(intern!(py, "data_received"))?.is(tuple_item(originals, 1)) {
            return Ok(false);
        }
        let next = type_version(protocol);
        if next != 0 {
            cache.proto_ver.store(next, Ordering::Relaxed);
        }
    }
    let weak = dict_get(pdict.as_ref(), protocol, intern!(py, "_stream_reader_wr"))?;
    if weak.is_none() {
        return Ok(true);
    }
    let Some(reader) = weak.cast::<PyWeakrefReference>()?.upgrade() else {
        return Ok(true);
    };
    let reader_type = reader.get_type();
    if !reader_type.is(tuple_item(originals, 2)) && !reader_type.is(tuple_item(originals, 5)) {
        return Ok(false);
    }
    let rdict = dict_of(&reader);
    if !no_override(rdict.as_ref(), intern!(py, "feed_data"))?
        || !no_override(rdict.as_ref(), intern!(py, "_wakeup_waiter"))?
    {
        return Ok(false);
    }
    let r_tp = reader_type.as_type_ptr() as usize;
    let r_ver = type_version(&reader);
    if r_ver == 0 || cache.reader_tp.load(Ordering::Relaxed) != r_tp || cache.reader_ver.load(Ordering::Relaxed) != r_ver {
        if !reader_type.getattr(intern!(py, "feed_data"))?.is(tuple_item(originals, 3))
            || !reader_type.getattr(intern!(py, "_wakeup_waiter"))?.is(tuple_item(originals, 4))
        {
            return Ok(false);
        }
        let next = type_version(&reader);
        if next != 0 {
            cache.reader_tp.store(r_tp, Ordering::Relaxed);
            cache.reader_ver.store(next, Ordering::Relaxed);
        }
    }
    if dict_get(rdict.as_ref(), &reader, intern!(py, "_eof"))?.is_truthy()? {
        return Ok(false);
    }
    let Ok(limit) = dict_get(rdict.as_ref(), &reader, intern!(py, "_limit"))?.cast_into::<PyInt>() else {
        return Ok(false);
    };
    let limit: usize = limit.extract().unwrap_or(usize::MAX);
    let held = dict_get(rdict.as_ref(), &reader, intern!(py, "_buffer"))?;
    let Ok(buffer) = held.cast_exact::<PyByteArray>() else {
        return Ok(false);
    };
    let before = buffer.len();
    buffer.resize(before + data.len())?;
    // SAFETY: `buffer` was just resized to `before + data.len()`.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.data().add(before), data.len()) };
    let size = before + data.len();
    wake(&reader, rdict.as_ref())?;
    if size > limit.saturating_mul(2) {
        pause(&reader, rdict.as_ref())?;
    }
    Ok(true)
}

#[inline]
fn wake(reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
    let py = reader.py();
    let name = intern!(py, "_waiter");
    let waiter = dict_get(rdict, reader, name)?;
    if waiter.is_none() {
        return Ok(());
    }
    dict_set(rdict, reader, name, &py.None().into_bound(py))?;
    // SAFETY: `waiter` is a valid object and GIL is held; avoid tuple allocation.
    let cancelled = unsafe {
        let res = ffi::PyObject_CallMethodNoArgs(waiter.as_ptr(), intern!(py, "cancelled").as_ptr());
        Bound::from_owned_ptr_or_err(py, res)?
    };
    if !cancelled.is_truthy()? {
        let args = [waiter.as_ptr(), py.None().as_ptr()];
        unsafe {
            let res = ffi::PyObject_VectorcallMethod(
                intern!(py, "set_result").as_ptr(),
                args.as_ptr(),
                2,
                std::ptr::null_mut(),
            );
            Bound::from_owned_ptr_or_err(py, res)?;
        }
    }
    Ok(())
}

fn pause(reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
    let py = reader.py();
    let transport = dict_get(rdict, reader, intern!(py, "_transport"))?;
    let paused = intern!(py, "_paused");
    if transport.is_none() || dict_get(rdict, reader, paused)?.is_truthy()? {
        return Ok(());
    }
    match transport.call_method0(intern!(py, "pause_reading")) {
        Ok(_) => dict_set(rdict, reader, paused, &PyBool::new(py, true).to_owned().into_any()),
        Err(error) if error.is_instance_of::<PyNotImplementedError>(py) => {
            dict_set(rdict, reader, intern!(py, "_transport"), &py.None().into_bound(py))
        }
        Err(error) => Err(error),
    }
}
