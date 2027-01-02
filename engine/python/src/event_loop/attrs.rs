//! CPython `PyGetSetDef` slots for `BaseEventLoop` / `SelectorEventLoop` internal
//! attributes so `Vector2Loop.__dict__` stays empty and `PyDict_GetItemRef`
//! hits the empty-dict fast path on every `get_debug`/`is_running`/`call_soon`.

use std::ffi::{CStr, c_int, c_void};

use pyo3::exceptions::PyAttributeError;
use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::PyType;

use super::LoopCore;

const NAMES: [&CStr; 24] = [
    c"_asyncgens",
    c"_asyncgens_shutdown_called",
    c"_clock_resolution",
    c"_coroutine_origin_tracking_enabled",
    c"_coroutine_origin_tracking_saved_depth",
    c"_csock",
    c"_current_handle",
    c"_debug",
    c"_default_executor",
    c"_exception_handler",
    c"_executor_shutdown_called",
    c"_internal_fds",
    c"_old_agen_hooks",
    c"_ready",
    c"_scheduled",
    c"_selector",
    c"_signal_handlers",
    c"_ssock",
    c"_task_factory",
    c"_timer_cancelled_count",
    c"_transports",
    c"_unix_server_sockets",
    c"_watcher",
    c"slow_callback_duration",
];

pub(super) const COUNT: usize = NAMES.len();
pub(super) type Attrs = [Option<Py<PyAny>>; COUNT];

pub(super) fn visit(attrs: &Attrs, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
    for item in attrs {
        visit.call(item)?;
    }
    Ok(())
}

unsafe extern "C" fn get(slf: *mut ffi::PyObject, closure: *mut c_void) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for getset descriptor calls on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let index = closure as usize;
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let found = core.get().local.with(py, |state| state.attrs[index].as_ref().map(|v| v.clone_ref(py)));
    match found {
        Some(value) => value.into_ptr(),
        None => {
            let name = NAMES[index].to_str().unwrap_or("");
            PyAttributeError::new_err(format!("'LoopCore' object has no attribute '{name}'")).restore(py);
            std::ptr::null_mut()
        }
    }
}

unsafe extern "C" fn set(slf: *mut ffi::PyObject, value: *mut ffi::PyObject, closure: *mut c_void) -> c_int {
    // SAFETY: CPython holds the GIL for getset descriptor calls on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let index = closure as usize;
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let deleting = value.is_null();
    let next = (!deleting).then(|| unsafe { Bound::from_borrowed_ptr(py, value) }.unbind());
    let old = core.get().local.with(py, |state| std::mem::replace(&mut state.attrs[index], next));
    if deleting && old.is_none() {
        let name = NAMES[index].to_str().unwrap_or("");
        PyAttributeError::new_err(format!("'LoopCore' object has no attribute '{name}'")).restore(py);
        return -1;
    }
    if let Some(old) = old {
        super::gil::drop_py(py, old);
    }
    0
}

pub(super) fn register(on: &Bound<'_, PyType>) -> PyResult<()> {
    let py = on.py();
    for (index, name) in NAMES.iter().enumerate() {
        let def = Box::leak(Box::new(ffi::PyGetSetDef {
            name: name.as_ptr(),
            get: Some(get),
            set: Some(set),
            doc: std::ptr::null(),
            closure: index as *mut c_void,
        }));
        // SAFETY: `on` and `def` live for the process lifetime.
        let descr = unsafe { Bound::from_owned_ptr_or_err(py, ffi::PyDescr_NewGetSet(on.as_type_ptr(), def)) }?;
        on.setattr(name.to_str().unwrap_or_default(), descr)?;
    }
    Ok(())
}
