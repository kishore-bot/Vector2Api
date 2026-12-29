//! The `Caller` object of Python for a verified identity. It is made once and
//! shared by the requests of that identity.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_runtime::Call;
use v2_security::{Access, Identity, Verified};

use crate::values::Caller;

/// The caller of a call, as it counts for this request.
pub(crate) fn verified(identity: Option<Arc<Identity>>, access: Option<Access>) -> Option<Verified> {
    identity.map(|identity| Verified {
        identity,
        access: access.map(Arc::new),
    })
}

/// The same, taken out of a call.
pub(super) fn of_call(call: &mut Call) -> Option<Verified> {
    verified(call.identity.take(), call.access.take())
}

/// With roles of a route the object is made for the request, because what
/// counts differs from route to route.
pub(super) fn caller_object(py: Python<'_>, who: &Verified) -> PyResult<Py<PyAny>> {
    let shared = who.access.is_none();
    if shared && let Some(kept) = who.identity.kept::<Py<PyAny>>() {
        return Ok(kept.clone_ref(py));
    }
    let caller = Caller {
        tenant: who.tenant().to_owned(),
        user_id: who.user().to_owned(),
        permissions: who.permissions().map(str::to_owned).collect(),
    };
    let made = Bound::new(py, caller)?.into_any().unbind();
    if shared {
        who.identity.keep(made.clone_ref(py));
    }
    Ok(made)
}
