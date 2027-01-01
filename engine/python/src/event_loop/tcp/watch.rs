//! The dict watcher of CPython: says when the attributes of a watched object changed,
//! so that what was read from them can be kept until then.

use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

const PYDICT_EVENT_ADDED: c_int = 0;
const PYDICT_EVENT_MODIFIED: c_int = 1;
const GEN_LEN: usize = 1024;

thread_local! {
    static RUST_WRITING_ITEM: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

struct WriteGuard((usize, usize));

impl Drop for WriteGuard {
    fn drop(&mut self) {
        RUST_WRITING_ITEM.with(|cell| cell.set(self.0));
    }
}

type PyDictWatchCallback = unsafe extern "C" fn(
    event: c_int,
    dict: *mut ffi::PyObject,
    key: *mut ffi::PyObject,
    new_value: *mut ffi::PyObject,
) -> c_int;

// PyO3 does not declare these two. On Windows it links the DLL of Python by name and
// without an import library, so they name it as well.
#[cfg_attr(all(windows, Py_3_15), link(name = "python315", kind = "raw-dylib"))]
#[cfg_attr(all(windows, Py_3_14, not(Py_3_15)), link(name = "python314", kind = "raw-dylib"))]
#[cfg_attr(all(windows, Py_3_13, not(Py_3_14)), link(name = "python313", kind = "raw-dylib"))]
unsafe extern "C" {
    fn PyDict_AddWatcher(callback: PyDictWatchCallback) -> c_int;
    fn PyDict_Watch(watcher_id: c_int, dict: *mut ffi::PyObject) -> c_int;
}

static DICT_GEN: [AtomicU64; GEN_LEN] = [const { AtomicU64::new(1) }; GEN_LEN];
static WATCHER_ID: OnceLock<c_int> = OnceLock::new();

unsafe extern "C" fn on_dict_event(
    event: c_int,
    dict: *mut ffi::PyObject,
    key: *mut ffi::PyObject,
    _new_value: *mut ffi::PyObject,
) -> c_int {
    if (event == PYDICT_EVENT_ADDED || event == PYDICT_EVENT_MODIFIED)
        && RUST_WRITING_ITEM.with(std::cell::Cell::get) == (dict as usize, key as usize)
    {
        return 0;
    }
    let idx = ((dict as usize) >> 5) & (GEN_LEN - 1);
    DICT_GEN[idx].fetch_add(1, Ordering::Relaxed);
    0
}

#[inline]
pub(super) fn dict_gen(dict: *mut ffi::PyObject) -> u64 {
    DICT_GEN[((dict as usize) >> 5) & (GEN_LEN - 1)].load(Ordering::Relaxed)
}

#[inline]
pub(super) fn watchers_available() -> bool {
    WATCHER_ID.get().is_none_or(|&wid| wid >= 0)
}

#[inline]
pub(super) fn watch_dict(dict: &Bound<'_, PyDict>) -> bool {
    let wid = *WATCHER_ID.get_or_init(|| {
        // SAFETY: GIL is held when registering the dict watcher.
        let id = unsafe { PyDict_AddWatcher(on_dict_event) };
        if id < 0 {
            unsafe { ffi::PyErr_Clear() };
        }
        id
    });
    if wid < 0 {
        return false;
    }
    // SAFETY: `wid` is registered and `dict` is a valid `PyDict`.
    if unsafe { PyDict_Watch(wid, dict.as_ptr()) } != 0 {
        unsafe { ffi::PyErr_Clear() };
        return false;
    }
    true
}

/// Writes `dict[key] = value` while suppressing invalidation of `(dict, key)` on the current thread
/// for `ADDED`/`MODIFIED` events. Callers must avoid arbitrary `__del__` on the replaced value.
#[inline]
pub(super) fn set_watched_item(dict: &Bound<'_, PyDict>, key: &Bound<'_, PyString>, value: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = dict.py();
    let _guard = RUST_WRITING_ITEM.with(|cell| WriteGuard(cell.replace((dict.as_ptr() as usize, key.as_ptr() as usize))));
    // SAFETY: `dict`, `key`, and `value` are valid Python objects and GIL is held.
    let rc = unsafe { ffi::PyDict_SetItem(dict.as_ptr(), key.as_ptr(), value.as_ptr()) };
    if rc == 0 { Ok(()) } else { Err(PyErr::fetch(py)) }
}
