//! The asker of a request: the verified caller, as a handle that a module can
//! give back to the app (door 2). It is made only when a module in use says
//! `caller = true`, so an app without one never makes it.
//!
//! The handle is an index and a generation in one number. It is ended when the
//! request ends, and it never leaves the process: Python sees the tenant and the
//! user only.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use v2_loader::Holder;

use crate::values::Caller;

#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Asker {
    #[pyo3(get)]
    tenant: String,
    #[pyo3(get)]
    user: String,
    /// The handle, as the module cell carries it (a bit pattern of the number).
    handle: u64,
    open: AtomicBool,
}

impl Asker {
    /// Opens a handle for the caller of one request. `depth` is the number of module
    /// calls that led to it, and `until` its end; a stream has none.
    ///
    /// # Errors
    /// The worker has no room for one more request with a caller.
    pub(crate) fn open(id: u32, caller: &Caller, depth: u8, until: Option<Instant>) -> PyResult<Self> {
        let holder = Holder {
            caller: id,
            tenant: caller.tenant.clone(),
            user: caller.user_id.clone(),
            permissions: caller.permissions.clone(),
            depth,
            until,
        };
        let handle = v2_loader::open_handle(holder).ok_or_else(|| {
            PyRuntimeError::new_err(
                "too many requests with a module caller run at once. Raise [limits] or lower the load.",
            )
        })?;
        Ok(Self {
            tenant: caller.tenant.clone(),
            user: caller.user_id.clone(),
            handle,
            open: AtomicBool::new(true),
        })
    }

    pub(crate) fn tenant(&self) -> &str {
        &self.tenant
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    /// The handle for a module cell.
    pub(crate) fn handle(&self) -> u64 {
        self.handle
    }

    /// The permissions of the caller, copied for a module cell.
    pub(crate) fn permissions(&self) -> Vec<String> {
        v2_loader::handle_holder(self.handle).map_or_else(Vec::new, |holder| holder.permissions)
    }

    /// Ends the handle. Later use of it is refused by the modules.
    pub(crate) fn end(&self) {
        if self.open.swap(false, Relaxed) {
            v2_loader::close_handle(self.handle);
        }
    }
}

#[pymethods]
impl Asker {
    /// Ends the handle now. Called when the request ends; also when it is dropped.
    fn close(&self) {
        self.end();
    }
}

impl Drop for Asker {
    fn drop(&mut self) {
        self.end();
    }
}
