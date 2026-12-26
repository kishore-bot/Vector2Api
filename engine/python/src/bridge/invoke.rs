//! Calls Python without the detours of its own API: no tuple and no dict for
//! the arguments, and no method call for a context.

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::PyTuple;

/// Arguments that need no allocation.
const FEW: usize = 8;

/// `function(*args)`. With `names`, the last arguments have these names.
pub(crate) fn call<'py>(
    function: &Bound<'py, PyAny>,
    args: &[Bound<'py, PyAny>],
    names: Option<&Bound<'py, PyTuple>>,
) -> PyResult<Bound<'py, PyAny>> {
    let named = names.map_or(0, |names| names.len());
    assert!(named <= args.len(), "more names than arguments");
    let mut few = [std::ptr::null_mut(); FEW];
    let many: Vec<_>;
    let pointers: &[*mut ffi::PyObject] = if args.len() <= FEW {
        for (place, arg) in few.iter_mut().zip(args) {
            *place = arg.as_ptr();
        }
        &few[..args.len()]
    } else {
        many = args.iter().map(Bound::as_ptr).collect();
        &many
    };
    // SAFETY: the interpreter is attached, because `function` is bound to it.
    // The pointers are borrowed from `args` and `names`, which outlive the
    // call. There are `args.len()` of them, the named ones last. The result is
    // a new reference, or null with an exception set.
    unsafe {
        let made = ffi::PyObject_Vectorcall(
            function.as_ptr(),
            pointers.as_ptr(),
            args.len() - named,
            names.map_or(std::ptr::null_mut(), |names| names.as_ptr()),
        );
        Bound::from_owned_ptr_or_err(function.py(), made)
    }
}

/// Runs `work` in a copy of the current context, as a Task does. Without it a
/// context variable that a handler sets would be visible to later requests.
pub(crate) fn in_own_context<'py, T>(
    py: Python<'py>,
    work: impl FnOnce() -> PyResult<T>,
) -> PyResult<T> {
    struct Inside<'py>(Bound<'py, PyAny>);

    impl Drop for Inside<'_> {
        fn drop(&mut self) {
            // SAFETY: attached, and this context was entered by this thread.
            // What was entered inside it has been left by now.
            if unsafe { ffi::PyContext_Exit(self.0.as_ptr()) } != 0 {
                PyErr::fetch(self.0.py()).write_unraisable(self.0.py(), None);
            }
        }
    }

    // SAFETY: attached. The result is a new reference, or null with an
    // exception set.
    let context = unsafe { Bound::from_owned_ptr_or_err(py, ffi::PyContext_CopyCurrent())? };
    // SAFETY: attached, and `context` is a context that nobody has entered.
    if unsafe { ffi::PyContext_Enter(context.as_ptr()) } != 0 {
        return Err(PyErr::fetch(py));
    }
    let _inside = Inside(context);
    work()
}
