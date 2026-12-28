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
use v2_abi::Cell;
use v2_loader::Holder;
use v2_security::Verified;

#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Asker {
    who: Verified,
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
    pub(crate) fn open(who: Verified, depth: u8, until: Option<Instant>) -> PyResult<Self> {
        let holder = Holder {
            who: who.clone(),
            depth,
            until,
        };
        let handle = v2_loader::open_handle(holder).ok_or_else(|| {
            PyRuntimeError::new_err(
                "too many requests with a module caller run at once. Raise [limits] or lower the load.",
            )
        })?;
        Ok(Self {
            who,
            handle,
            open: AtomicBool::new(true),
        })
    }

    /// The handle for a module cell.
    pub(crate) fn handle(&self) -> u64 {
        self.handle
    }

    /// The permissions that count, for a module cell. None after the request.
    pub(crate) fn permissions(&self) -> impl Iterator<Item = &str> {
        let open = self.open.load(Relaxed);
        open.then(|| self.who.permissions()).into_iter().flatten()
    }

    /// A limited credential, such as an API key.
    pub(crate) fn limited(&self) -> bool {
        self.who.limited()
    }

    /// Gives the handle to who ends it from now on. None: it has ended.
    pub(crate) fn give(&self) -> Option<u64> {
        self.open.swap(false, Relaxed).then_some(self.handle)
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
    #[getter]
    pub(crate) fn tenant(&self) -> &str {
        self.who.tenant()
    }

    #[getter]
    pub(crate) fn user(&self) -> &str {
        self.who.user()
    }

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

/// `[entry, [handle, tenant, user, permissions, limited] or NULL, rest...]`: the
/// arguments of a service of a module that the engine calls for a caller.
///
/// # Errors
/// A text or a list is too long for a cell.
pub(crate) fn with_asker_args<R>(
    entry: &str,
    asker: Option<(u64, &str, &str, &[&str], bool)>,
    rest: &[Cell<'_>],
    call: impl FnOnce(&Cell<'_>) -> R,
) -> Result<R, ()> {
    let text = |text| Cell::text(text).map_err(drop);
    let permissions: Vec<Cell<'_>> = match asker {
        Some((.., permissions, _)) => permissions.iter().map(|one| text(one)).collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    let parts = match asker {
        Some((handle, tenant, user, _, limited)) => Some([
            Cell::int(handle as i64),
            text(tenant)?,
            text(user)?,
            Cell::list(&permissions).map_err(drop)?,
            Cell::bool(limited),
        ]),
        None => None,
    };
    let asker = match &parts {
        Some(parts) => Cell::list(parts).map_err(drop)?,
        None => Cell::NULL,
    };
    let mut args = vec![text(entry)?, asker];
    args.extend_from_slice(rest);
    Ok(call(&Cell::list(&args).map_err(drop)?))
}
