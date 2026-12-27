//! The caller of a request, or of a session, as a service of a module gets it: a
//! handle for `engine.call/1`, and the asker list in the arguments.

use std::time::Instant;

use v2_abi::Cell;
use v2_loader::{Holder, close_handle, open_handle};
use v2_security::Verified;

use super::web::text;

/// The handle of the caller. It ends when this is dropped.
pub(super) struct Lease(u64);

impl Lease {
    /// None without a caller. `Err`: the worker has no room for one more.
    pub(super) fn of(who: Option<&Verified>, depth: u8, until: Option<Instant>) -> Result<Option<Self>, ()> {
        let Some(who) = who else {
            return Ok(None);
        };
        let holder = Holder { who: who.clone(), depth, until };
        open_handle(holder).map(|handle| Some(Self(handle))).ok_or(())
    }

    /// The handle, to close it before this is dropped. Closing twice does nothing.
    pub(super) fn number(&self) -> u64 {
        self.0
    }

    /// Hands the handle on: who takes the number closes it.
    pub(super) fn keep(self) -> u64 {
        let number = self.0;
        std::mem::forget(self);
        number
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}

/// Calls `make` with `[handle, tenant, user, permissions, limited]`, or NULL
/// without a caller. The cells live only during the call.
pub(super) fn with_asker<R>(lease: Option<&Lease>, who: Option<&Verified>, make: impl FnOnce(Cell<'_>) -> R) -> R {
    let permissions: Vec<Cell<'_>> = who.map_or_else(Vec::new, |who| who.permissions().map(text).collect());
    let permission_list = Cell::list(&permissions).unwrap_or(Cell::NULL);
    let items = match (lease, who) {
        (Some(lease), Some(who)) => Some([
            // A bit pattern, as `engine.call/1` reads it back: the top bit may be set.
            Cell::int(lease.0 as i64),
            text(who.tenant()),
            text(who.user()),
            permission_list,
            Cell::bool(who.limited()),
        ]),
        _ => None,
    };
    make(items.as_ref().and_then(|items| Cell::list(items).ok()).unwrap_or(Cell::NULL))
}
