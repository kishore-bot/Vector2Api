//! Fast feed path for unmodified `asyncio.StreamReaderProtocol` + `StreamReader`.

use pyo3::exceptions::PyNotImplementedError;
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyByteArray, PyDict, PyInt, PyString, PyTuple, PyWeakrefMethods, PyWeakrefReference};

use super::super::LoopCore;
use super::super::gil::drop_py;
use super::{Takes, TcpTransport};
use super::stream_cache::{ReaderTable, check_reader_overrides, wake_waiter};
use super::watch::{dict_gen, set_watched_item, watch_dict, watchers_available};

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
pub(super) fn no_override(dict: Option<&Bound<'_, PyDict>>, name: &Bound<'_, PyString>) -> PyResult<bool> {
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

#[cold]
#[inline(never)]
fn validate_and_cache_weak(
    py: Python<'_>,
    transport: &TcpTransport,
    protocol: &Bound<'_, PyAny>,
    originals: &Bound<'_, PyTuple>,
    pdict: Option<&Bound<'_, PyDict>>,
) -> PyResult<Option<Py<PyAny>>> {
    let p_ver = type_version(protocol);
    if !protocol.get_type().is(tuple_item(originals, 0)) || !no_override(pdict, intern!(py, "data_received"))? {
        return Ok(None);
    }
    if p_ver == 0 {
        return Ok(None);
    }
    if !protocol.get_type().getattr(intern!(py, "data_received"))?.is(tuple_item(originals, 1)) {
        return Ok(None);
    }
    let weak = dict_get(pdict, protocol, intern!(py, "_stream_reader_wr"))?;
    let next_ver = type_version(protocol);
    let (new_pdict, new_weak, new_ver, new_gen) = if let Some(pdict) = pdict
        && next_ver != 0
        && watch_dict(pdict)
    {
        (Some(pdict.clone().unbind()), Some(weak.clone().unbind()), next_ver, dict_gen(pdict.as_ptr()))
    } else {
        (None, None, 0, 0)
    };
    let old = transport.inner.with(py, |inner| {
        let Takes::Stream(cache) = &mut inner.takes else {
            return (new_pdict, new_weak);
        };
        let old_d = std::mem::replace(&mut cache.pdict, new_pdict);
        let old_w = std::mem::replace(&mut cache.weak, new_weak);
        cache.proto_ver = new_ver;
        cache.pdict_gen = new_gen;
        (old_d, old_w)
    });
    if let Some(d) = old.0 {
        drop_py(py, d);
    }
    if let Some(w) = old.1 {
        drop_py(py, w);
    }
    Ok(Some(weak.unbind()))
}

#[cold]
#[inline(never)]
fn feed_uncached(
    protocol: &Bound<'_, PyAny>,
    originals: &Bound<'_, PyTuple>,
    reader: &Bound<'_, PyAny>,
    rdict: Option<&Bound<'_, PyDict>>,
    data: &[u8],
) -> PyResult<bool> {
    let py = protocol.py();
    let reader_type = reader.get_type();
    if !no_override(rdict, intern!(py, "feed_data"))?
        || !no_override(rdict, intern!(py, "_wakeup_waiter"))?
        || !reader_type.getattr(intern!(py, "feed_data"))?.is(tuple_item(originals, 3))
        || !reader_type.getattr(intern!(py, "_wakeup_waiter"))?.is(tuple_item(originals, 4))
    {
        return Ok(false);
    }
    if dict_get(rdict, reader, intern!(py, "_eof"))?.is_truthy()? {
        return Ok(false);
    }
    let Ok(limit) = dict_get(rdict, reader, intern!(py, "_limit"))?.cast_into::<PyInt>() else {
        return Ok(false);
    };
    let limit: usize = limit.extract().unwrap_or(usize::MAX);
    let held = dict_get(rdict, reader, intern!(py, "_buffer"))?;
    let Ok(buffer) = held.cast_exact::<PyByteArray>() else {
        return Ok(false);
    };
    let before = buffer.len();
    buffer.resize(before + data.len())?;
    // SAFETY: `buffer` was just resized to `before + data.len()`.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.data().add(before), data.len()) };
    let size = before + data.len();
    wake_fallback(reader, rdict)?;
    if size > limit.saturating_mul(2) {
        pause(reader, rdict)?;
    }
    Ok(true)
}

/// Feeds `data` straight into `StreamReader._buffer` and wakes `_waiter`.
/// Returns `false` if the stream/protocol was subclassed or monkeypatched.
#[inline]
pub(super) fn feed(
    core_bound: &Bound<'_, LoopCore>,
    transport: &TcpTransport,
    protocol: &Bound<'_, PyAny>,
    data: &[u8],
) -> PyResult<bool> {
    let py = protocol.py();
    let pdict = dict_of(protocol);
    let p_ver = type_version(protocol);
    let (originals_opt, cached_weak, prev_rdict_ptr) = transport.inner.with(py, |inner| {
        let Takes::Stream(cache) = &inner.takes else {
            return (None, None, 0);
        };
        let hit = if let Some(pdict) = pdict.as_ref()
            && p_ver != 0
            && watchers_available()
            && let Some(cached_dict) = &cache.pdict
            && cached_dict.as_ptr() == pdict.as_ptr()
            && cache.proto_ver == p_ver
            && dict_gen(pdict.as_ptr()) == cache.pdict_gen
        {
            cache.weak.as_ref().map(|w| w.clone_ref(py))
        } else {
            None
        };
        (Some(cache.originals.clone_ref(py)), hit, cache.rdict_ptr)
    });
    let Some(originals_py) = originals_opt else {
        return Ok(false);
    };
    let res = feed_with_originals(
        core_bound,
        transport,
        protocol,
        originals_py.bind(py),
        pdict.as_ref(),
        cached_weak,
        prev_rdict_ptr,
        data,
    );
    drop_py(py, originals_py);
    res
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn feed_with_originals(
    core_bound: &Bound<'_, LoopCore>,
    transport: &TcpTransport,
    protocol: &Bound<'_, PyAny>,
    originals: &Bound<'_, PyTuple>,
    pdict: Option<&Bound<'_, PyDict>>,
    cached_weak: Option<Py<PyAny>>,
    prev_rdict_ptr: usize,
    data: &[u8],
) -> PyResult<bool> {
    let py = protocol.py();
    let core = core_bound.get();
    let weak = match cached_weak {
        Some(w) => w,
        None => match validate_and_cache_weak(py, transport, protocol, originals, pdict)? {
            Some(w) => w,
            None => return Ok(false),
        },
    };
    let weak_b = weak.bind(py);
    if weak_b.is_none() {
        drop_py(py, weak);
        return Ok(true);
    }
    let reader_opt = weak_b.cast::<PyWeakrefReference>()?.upgrade();
    drop_py(py, weak);
    let Some(reader) = reader_opt else {
        return Ok(true);
    };
    let reader_type = reader.get_type();
    if !reader_type.is(tuple_item(originals, 2)) && !reader_type.is(tuple_item(originals, 5)) {
        return Ok(false);
    }
    let rdict_opt = dict_of(&reader);
    let Some(rdict) = rdict_opt.as_ref() else {
        return feed_uncached(protocol, originals, &reader, None, data);
    };
    let cached = if watchers_available() {
        core.local.with(py, |state| state.readers.get(py, &reader, rdict))
    } else {
        None
    };
    let cached = match cached {
        Some(c) => c,
        None => {
            if !check_reader_overrides(&reader, rdict, originals)? {
                return Ok(false);
            }
            let Some(c) = ReaderTable::fetch(core, py, &reader, rdict, core_bound.as_ptr() as usize, Some((true, true)))? else {
                return feed_uncached(protocol, originals, &reader, Some(rdict), data);
            };
            c
        }
    };
    let rdict_ptr = rdict.as_ptr() as usize;
    if prev_rdict_ptr != rdict_ptr {
        transport.inner.with(py, |inner| {
            if let Takes::Stream(cache) = &mut inner.takes {
                cache.rdict_ptr = rdict_ptr;
            }
        });
    }
    if !cached.overrides_checked {
        let ok = check_reader_overrides(&reader, rdict, originals)?;
        core.local.with(py, |state| state.readers.set_overrides_ok(rdict, ok));
        if !ok {
            cached.dispose(py);
            return Ok(false);
        }
    } else if !cached.overrides_ok {
        cached.dispose(py);
        return Ok(false);
    }
    if cached.eof || !cached.limit_is_int {
        cached.dispose(py);
        return Ok(false);
    }
    let buffer = cached.buffer.bind(py);
    let before = buffer.len();
    let res = buffer.resize(before + data.len());
    if let Err(err) = res {
        cached.dispose(py);
        return Err(err);
    }
    // SAFETY: `buffer` was just resized to `before + data.len()`.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.data().add(before), data.len()) };
    let size = before + data.len();
    drop_py(py, cached.buffer);

    if let Some(waiter) = cached.waiter {
        if let Err(err) = set_watched_item(rdict, intern!(py, "_waiter"), &py.None().into_bound(py)) {
            drop_py(py, waiter);
            return Err(err);
        }
        drop(core.local.with(py, |state| state.readers.set_waiter(rdict, None)));
        let waiter_b = waiter.bind(py);
        if let Err(err) = wake_waiter(py, waiter_b) {
            drop_py(py, waiter);
            return Err(err);
        }
        drop_py(py, waiter);
    }
    if size > cached.limit.saturating_mul(2) && !cached.paused {
        pause_cached(core, &reader, rdict)?;
    }
    Ok(true)
}

#[cold]
#[inline(never)]
fn wake_fallback(reader: &Bound<'_, PyAny>, rdict: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
    let py = reader.py();
    let name = intern!(py, "_waiter");
    let waiter = dict_get(rdict, reader, name)?;
    if waiter.is_none() {
        return Ok(());
    }
    dict_set(rdict, reader, name, &py.None().into_bound(py))?;
    wake_waiter(py, &waiter)
}

#[cold]
#[inline(never)]
fn pause_cached(core: &LoopCore, reader: &Bound<'_, PyAny>, rdict: &Bound<'_, PyDict>) -> PyResult<()> {
    let py = reader.py();
    let transport = dict_get(Some(rdict), reader, intern!(py, "_transport"))?;
    let paused = intern!(py, "_paused");
    if transport.is_none() {
        return Ok(());
    }
    match transport.call_method0(intern!(py, "pause_reading")) {
        Ok(_) => {
            set_watched_item(rdict, paused, &PyBool::new(py, true).to_owned().into_any())?;
            core.local.with(py, |state| state.readers.set_paused(rdict, true));
            Ok(())
        }
        Err(error) if error.is_instance_of::<PyNotImplementedError>(py) => {
            dict_set(Some(rdict), reader, intern!(py, "_transport"), &py.None().into_bound(py))
        }
        Err(error) => Err(error),
    }
}

#[cold]
#[inline(never)]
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
