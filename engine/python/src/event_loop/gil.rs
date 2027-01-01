//! Single-thread cell guarded by CPython's GIL (`Python<'_>`).
//!
//! No closure passed to [`GilCell::with`] may call arbitrary Python code or
//! drop a `Py<T>` whose destructor can re-enter this cell.

#[cfg(debug_assertions)]
use std::cell::Cell;
use std::cell::UnsafeCell;

use pyo3::{Py, Python};

pub(super) struct GilCell<T> {
    value: UnsafeCell<T>,
    #[cfg(debug_assertions)]
    borrowed: Cell<bool>,
}

// SAFETY: Every access requires a `Python<'_>` token (GIL held) and never
// aliases across Python calls or `PyEval_SaveThread`.
unsafe impl<T: Send> Sync for GilCell<T> {}

impl<T> GilCell<T> {
    pub(super) fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
            #[cfg(debug_assertions)]
            borrowed: Cell::new(false),
        }
    }

    #[inline]
    pub(super) fn with<R>(&self, _py: Python<'_>, body: impl FnOnce(&mut T) -> R) -> R {
        #[cfg(debug_assertions)]
        struct Guard<'a>(&'a Cell<bool>);
        #[cfg(debug_assertions)]
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        #[cfg(debug_assertions)]
        let _guard = {
            assert!(!self.borrowed.replace(true), "re-entrant borrow of GilCell");
            Guard(&self.borrowed)
        };
        // SAFETY: GIL is held and no nested borrow exists.
        body(unsafe { &mut *self.value.get() })
    }

    /// Read-only access for CPython GC `__traverse__` (which cannot take `Python<'_>`).
    #[inline]
    pub(super) fn traverse<R>(&self, body: impl FnOnce(&T) -> R) -> Option<R> {
        #[cfg(debug_assertions)]
        if self.borrowed.get() {
            return None;
        }
        // SAFETY: GC traversal runs with stop-the-world / GIL held and only reads fields.
        Some(body(unsafe { &*self.value.get() }))
    }
}

impl<T: Default> Default for GilCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// Decrements `Py<T>` using the held `Python<'_>` token, skipping PyO3's TLS check.
#[inline]
pub(super) fn drop_py<T>(py: Python<'_>, obj: Py<T>) {
    let _ = py;
    // SAFETY: `py` witnesses GIL attachment.
    unsafe { pyo3::ffi::Py_DECREF(obj.into_ptr()) };
}
