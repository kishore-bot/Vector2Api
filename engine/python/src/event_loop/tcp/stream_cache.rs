//! `PyDict_Watch`-guarded `StreamReader` attribute cache and unbound `_asyncio.Future` dispatch.

use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyByteArray, PyDict, PyInt, PyString, PyTuple};

use super::super::gil::drop_py;
use super::stream::{dict_get, dict_peek, no_override};

const PYDICT_EVENT_ADDED: c_int = 0;
const PYDICT_EVENT_MODIFIED: c_int = 1;
const GEN_LEN: usize = 1024;
const TABLE_LEN: usize = 64;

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

struct FutureApi {
    cls: usize,
    _cls_obj: Py<PyAny>,
    cancelled: Py<PyAny>,
    set_result: Py<PyAny>,
}

fn future_api(py: Python<'_>) -> PyResult<&'static FutureApi> {
    static API: PyOnceLock<FutureApi> = PyOnceLock::new();
    API.get_or_try_init(py, || -> PyResult<FutureApi> {
        let cls = py.import("asyncio")?.getattr("Future")?;
        let cancelled = cls.getattr(intern!(py, "cancelled"))?.unbind();
        let set_result = cls.getattr(intern!(py, "set_result"))?.unbind();
        let cls_ptr = cls.as_ptr() as usize;
        Ok(FutureApi { cls: cls_ptr, _cls_obj: cls.unbind(), cancelled, set_result })
    })
}

#[inline]
pub(super) fn wake_waiter(py: Python<'_>, waiter: &Bound<'_, PyAny>) -> PyResult<()> {
    if let Ok(api) = future_api(py)
        && unsafe { ffi::Py_TYPE(waiter.as_ptr()) } as usize == api.cls
    {
        let mut self_arg = [waiter.as_ptr()];
        // SAFETY: `waiter` is an exact `_asyncio.Future` and GIL is held.
        let cancelled_obj = unsafe {
            let res = ffi::PyObject_Vectorcall(api.cancelled.as_ptr(), self_arg.as_mut_ptr(), 1, std::ptr::null_mut());
            Bound::from_owned_ptr_or_err(py, res)?
        };
        let is_cancelled = cancelled_obj.is_truthy()?;
        drop_py(py, cancelled_obj.unbind());
        if !is_cancelled {
            let mut set_args = [waiter.as_ptr(), py.None().as_ptr()];
            let done_obj = unsafe {
                let res = ffi::PyObject_Vectorcall(api.set_result.as_ptr(), set_args.as_mut_ptr(), 2, std::ptr::null_mut());
                Bound::from_owned_ptr_or_err(py, res)?
            };
            drop_py(py, done_obj.unbind());
        }
        return Ok(());
    }
    wake_waiter_fallback(py, waiter)
}

#[cold]
#[inline(never)]
fn wake_waiter_fallback(py: Python<'_>, waiter: &Bound<'_, PyAny>) -> PyResult<()> {
    let cancelled = unsafe {
        let res = ffi::PyObject_CallMethodNoArgs(waiter.as_ptr(), intern!(py, "cancelled").as_ptr());
        Bound::from_owned_ptr_or_err(py, res)?
    };
    if !cancelled.is_truthy()? {
        let args = [waiter.as_ptr(), py.None().as_ptr()];
        unsafe {
            let res = ffi::PyObject_VectorcallMethod(intern!(py, "set_result").as_ptr(), args.as_ptr(), 2, std::ptr::null_mut());
            Bound::from_owned_ptr_or_err(py, res)?;
        }
    }
    Ok(())
}

pub(in crate::event_loop) struct ReaderSlot {
    reader_ptr: usize,
    rdict_ptr: usize,
    rdict_gen: u64,
    pub(super) r_tp: usize,
    r_ver: u32,
    pub(super) buffer: Py<PyByteArray>,
    pub(super) waiter: Option<Py<PyAny>>,
    pub(super) limit: usize,
    pub(super) limit_is_int: bool,
    pub(super) eof: bool,
    pub(super) paused: bool,
    pub(super) has_exception: bool,
    pub(super) loop_is_core: bool,
    pub(super) overrides_checked: bool,
    pub(super) overrides_ok: bool,
}

impl ReaderSlot {
    pub(super) fn dispose(self, py: Python<'_>) {
        drop_py(py, self.buffer);
        if let Some(waiter) = self.waiter {
            drop_py(py, waiter);
        }
    }
}

/// Snapshot copied out of `LocalState::readers` before releasing `GilCell`.
pub(super) struct CachedReader {
    pub(super) buffer: Py<PyByteArray>,
    pub(super) waiter: Option<Py<PyAny>>,
    pub(super) limit: usize,
    pub(super) limit_is_int: bool,
    pub(super) eof: bool,
    pub(super) paused: bool,
    pub(super) has_exception: bool,
    pub(super) loop_is_core: bool,
    pub(super) overrides_checked: bool,
    pub(super) overrides_ok: bool,
}

impl CachedReader {
    pub(super) fn dispose(self, py: Python<'_>) {
        drop_py(py, self.buffer);
        if let Some(waiter) = self.waiter {
            drop_py(py, waiter);
        }
    }
}

#[derive(Default)]
pub(in crate::event_loop) struct ReaderTable {
    slots: Vec<Option<ReaderSlot>>,
}

impl ReaderTable {
    #[inline]
    fn idx(rdict_ptr: usize) -> usize {
        (rdict_ptr >> 5) & (TABLE_LEN - 1)
    }

    #[inline]
    pub(super) fn get(
        &self,
        py: Python<'_>,
        reader: &Bound<'_, PyAny>,
        rdict: &Bound<'_, PyDict>,
    ) -> Option<CachedReader> {
        if self.slots.is_empty() {
            return None;
        }
        let rdict_ptr = rdict.as_ptr() as usize;
        let slot = self.slots[Self::idx(rdict_ptr)].as_ref()?;
        let reader_ptr = reader.as_ptr() as usize;
        let r_tp_ptr = unsafe { ffi::Py_TYPE(reader.as_ptr()) };
        let r_ver = unsafe { (*r_tp_ptr).tp_version_tag };
        if slot.reader_ptr != reader_ptr
            || slot.rdict_ptr != rdict_ptr
            || r_ver == 0
            || slot.r_ver != r_ver
            || slot.r_tp != r_tp_ptr as usize
            || slot.rdict_gen != dict_gen(rdict.as_ptr())
        {
            return None;
        }
        Some(CachedReader {
            buffer: slot.buffer.clone_ref(py),
            waiter: slot.waiter.as_ref().map(|w| w.clone_ref(py)),
            limit: slot.limit,
            limit_is_int: slot.limit_is_int,
            eof: slot.eof,
            paused: slot.paused,
            has_exception: slot.has_exception,
            loop_is_core: slot.loop_is_core,
            overrides_checked: slot.overrides_checked,
            overrides_ok: slot.overrides_ok,
        })
    }

    #[inline]
    pub(super) fn insert(&mut self, py: Python<'_>, slot: ReaderSlot) {
        if self.slots.is_empty() {
            self.slots.resize_with(TABLE_LEN, || None);
        }
        let idx = Self::idx(slot.rdict_ptr);
        if let Some(old) = self.slots[idx].replace(slot) {
            old.dispose(py);
        }
    }

    #[inline]
    pub(super) fn set_waiter(&mut self, py: Python<'_>, rdict: &Bound<'_, PyDict>, waiter: Option<Py<PyAny>>) {
        if self.slots.is_empty() {
            return;
        }
        let rdict_ptr = rdict.as_ptr() as usize;
        if let Some(slot) = &mut self.slots[Self::idx(rdict_ptr)]
            && slot.rdict_ptr == rdict_ptr
        {
            if let Some(old) = std::mem::replace(&mut slot.waiter, waiter) {
                drop_py(py, old);
            }
        } else if let Some(w) = waiter {
            drop_py(py, w);
        }
    }

    #[inline]
    pub(super) fn set_paused(&mut self, rdict: &Bound<'_, PyDict>, paused: bool) {
        if self.slots.is_empty() {
            return;
        }
        let rdict_ptr = rdict.as_ptr() as usize;
        if let Some(slot) = &mut self.slots[Self::idx(rdict_ptr)]
            && slot.rdict_ptr == rdict_ptr
        {
            slot.paused = paused;
        }
    }

    #[inline]
    pub(super) fn set_overrides_ok(&mut self, rdict: &Bound<'_, PyDict>, ok: bool) {
        if self.slots.is_empty() {
            return;
        }
        let rdict_ptr = rdict.as_ptr() as usize;
        if let Some(slot) = &mut self.slots[Self::idx(rdict_ptr)]
            && slot.rdict_ptr == rdict_ptr
        {
            slot.overrides_checked = true;
            slot.overrides_ok = ok;
        }
    }

    #[inline]
    pub(super) fn fetch(
        core: &super::super::LoopCore,
        py: Python<'_>,
        reader: &Bound<'_, PyAny>,
        rdict: &Bound<'_, PyDict>,
        core_ptr: usize,
        overrides: Option<(bool, bool)>,
    ) -> PyResult<Option<CachedReader>> {
        if !watchers_available() {
            return Ok(None);
        }
        if let Some(cached) = core.local.with(py, |state| state.readers.get(py, reader, rdict)) {
            return Ok(Some(cached));
        }
        let Some(slot) = populate_slot(py, reader, rdict, core_ptr, overrides)? else {
            return Ok(None);
        };
        let copy = CachedReader {
            buffer: slot.buffer.clone_ref(py),
            waiter: slot.waiter.as_ref().map(|w| w.clone_ref(py)),
            limit: slot.limit,
            limit_is_int: slot.limit_is_int,
            eof: slot.eof,
            paused: slot.paused,
            has_exception: slot.has_exception,
            loop_is_core: slot.loop_is_core,
            overrides_checked: slot.overrides_checked,
            overrides_ok: slot.overrides_ok,
        };
        core.local.with(py, |state| state.readers.insert(py, slot));
        Ok(Some(copy))
    }

    /// Removes the slot for `rdict_ptr` so the caller can dispose it outside `GilCell::with`.
    #[inline]
    pub(super) fn evict(&mut self, rdict_ptr: usize) -> Option<ReaderSlot> {
        if self.slots.is_empty() || rdict_ptr == 0 {
            return None;
        }
        let idx = Self::idx(rdict_ptr);
        if self.slots[idx].as_ref().is_some_and(|slot| slot.rdict_ptr == rdict_ptr) {
            self.slots[idx].take()
        } else {
            None
        }
    }

    pub(in crate::event_loop) fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        for slot in self.slots.iter().flatten() {
            visit.call(&slot.buffer)?;
            visit.call(&slot.waiter)?;
        }
        Ok(())
    }

    pub(in crate::event_loop) fn dispose(mut self, py: Python<'_>) {
        for slot in self.slots.drain(..).flatten() {
            slot.dispose(py);
        }
    }
}

pub(super) fn populate_slot(
    py: Python<'_>,
    reader: &Bound<'_, PyAny>,
    rdict: &Bound<'_, PyDict>,
    core_ptr: usize,
    overrides: Option<(bool, bool)>,
) -> PyResult<Option<ReaderSlot>> {
    if !watchers_available() {
        return Ok(None);
    }
    let held = dict_get(Some(rdict), reader, intern!(py, "_buffer"))?;
    let Ok(buffer) = held.cast_exact::<PyByteArray>() else {
        drop_py(py, held.unbind());
        return Ok(None);
    };
    let buffer = buffer.clone();
    let r_tp_ptr = unsafe { ffi::Py_TYPE(reader.as_ptr()) };
    let r_ver = unsafe { (*r_tp_ptr).tp_version_tag };
    if r_ver == 0 {
        drop_py(py, buffer.into_any().unbind());
        return Ok(None);
    }
    let exc = dict_get(Some(rdict), reader, intern!(py, "_exception"))?;
    let has_exception = !exc.is_none();
    drop_py(py, exc.unbind());

    let eof_obj = dict_get(Some(rdict), reader, intern!(py, "_eof"))?;
    let eof = eof_obj.is_truthy()?;
    drop_py(py, eof_obj.unbind());

    let paused_obj = dict_get(Some(rdict), reader, intern!(py, "_paused"))?;
    let paused = paused_obj.is_truthy()?;
    drop_py(py, paused_obj.unbind());

    let limit_obj = dict_get(Some(rdict), reader, intern!(py, "_limit"))?;
    let (limit, limit_is_int) = if let Ok(int) = limit_obj.cast_exact::<PyInt>() {
        (int.extract().unwrap_or(usize::MAX), true)
    } else {
        let f: f64 = limit_obj.extract()?;
        (if f.is_nan() || f < 0.0 { 0 } else { f.floor().min(usize::MAX as f64) as usize }, false)
    };
    drop_py(py, limit_obj.unbind());

    let waiter_obj = dict_peek(Some(rdict), intern!(py, "_waiter"))?;
    let waiter = match waiter_obj {
        Some(w) if !w.is_none() => Some(w.unbind()),
        Some(w) => {
            drop_py(py, w.unbind());
            None
        }
        None => match reader.getattr(intern!(py, "_waiter")) {
            Ok(w) if !w.is_none() => Some(w.unbind()),
            Ok(w) => {
                drop_py(py, w.unbind());
                None
            }
            Err(e) => return Err(e),
        },
    };

    let loop_obj = dict_get(Some(rdict), reader, intern!(py, "_loop"))?;
    let loop_is_core = core_ptr != 0 && loop_obj.as_ptr() as usize == core_ptr;
    drop_py(py, loop_obj.unbind());
    if !loop_is_core {
        drop_py(py, buffer.unbind());
        if let Some(w) = waiter {
            drop_py(py, w);
        }
        return Ok(None);
    }

    let (overrides_checked, overrides_ok) = overrides.unwrap_or((false, false));

    if !watch_dict(rdict) {
        drop_py(py, buffer.unbind());
        if let Some(w) = waiter {
            drop_py(py, w);
        }
        return Ok(None);
    }
    let rdict_gen = dict_gen(rdict.as_ptr());

    Ok(Some(ReaderSlot {
        reader_ptr: reader.as_ptr() as usize,
        rdict_ptr: rdict.as_ptr() as usize,
        rdict_gen,
        r_tp: r_tp_ptr as usize,
        r_ver,
        buffer: buffer.unbind(),
        waiter,
        limit,
        limit_is_int,
        eof,
        paused,
        has_exception,
        loop_is_core,
        overrides_checked,
        overrides_ok,
    }))
}

#[inline]
pub(super) fn check_reader_overrides(reader: &Bound<'_, PyAny>, rdict: &Bound<'_, PyDict>, originals: &Bound<'_, PyTuple>) -> PyResult<bool> {
    let py = reader.py();
    if !no_override(Some(rdict), intern!(py, "feed_data"))?
        || !no_override(Some(rdict), intern!(py, "_wakeup_waiter"))?
    {
        return Ok(false);
    }
    let reader_type = reader.get_type();
    // SAFETY: `originals` has 6 items.
    let orig_feed = unsafe { Bound::from_borrowed_ptr(py, ffi::PyTuple_GET_ITEM(originals.as_ptr(), 3)) };
    let orig_wake = unsafe { Bound::from_borrowed_ptr(py, ffi::PyTuple_GET_ITEM(originals.as_ptr(), 4)) };
    Ok(reader_type.getattr(intern!(py, "feed_data"))?.is(&orig_feed)
        && reader_type.getattr(intern!(py, "_wakeup_waiter"))?.is(&orig_wake))
}
