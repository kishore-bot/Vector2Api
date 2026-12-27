//! `@command(once=True)`: what the engine knows of a request with an
//! `Idempotency-Key`, and the answer that is stored for it. The claim itself is
//! a row that the database module writes in the transaction of the command
//! (`vector2/db/once.py`).

use bytes::Bytes;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_runtime::Keyed;
use v2_runtime::idempotency::{claim_id, claim_token, request_digests};
use v2_security::Verified;

use crate::declare::Operation;

/// The key of one request, read on the network thread, where its body is.
pub(crate) struct Sent {
    key: Box<str>,
    digest: Box<str>,
}

impl Sent {
    pub(crate) fn of(keyed: &Keyed, body: &[u8]) -> Box<Self> {
        Box::new(Self {
            key: keyed.key.clone(),
            digest: request_digests(&keyed.request, body).current,
        })
    }
}

/// How long the rows of one route stay, and the largest answer they take.
pub(super) type Keeping = (u32, usize);

/// The claim of one request.
pub(super) struct Claim {
    number: usize,
    id: String,
    user: String,
    route: String,
    digest: Box<str>,
    token: String,
    pub(super) keeping: Keeping,
}

impl Claim {
    /// `number` is that of the route. Without a verified user the user is empty,
    /// which the claim refuses.
    pub(super) fn new(
        number: usize,
        operation: &Operation,
        who: Option<&Verified>,
        sent: &Sent,
        keeping: Keeping,
    ) -> PyResult<Self> {
        let (tenant, user) = who.map_or(("", ""), |who| (who.tenant(), who.user()));
        let route = format!("{} {}", operation.method, operation.path);
        let token = claim_token()
            .ok_or_else(|| PyRuntimeError::new_err("the system gives no random bytes"))?;
        Ok(Self {
            number,
            id: claim_id(&[tenant, user, &route, &sent.key]),
            user: user.to_owned(),
            route,
            digest: sent.digest.clone(),
            token,
            keeping,
        })
    }

    /// `(route number, row id, user, route, digest, token, hours)`.
    pub(super) fn parts(&self) -> (usize, &str, &str, &str, &str, &str, u32) {
        let Self { number, id, user, route, digest, token, keeping } = self;
        (*number, id, user, route, digest, token, keeping.0)
    }
}

/// An answer that is encoded already: the one that is stored before the commit,
/// or the stored one of the first run. It goes to the client as it is.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Stored {
    pub(super) body: Bytes,
    /// What the method returned, on its first run and when `@on_success` asks.
    pub(super) first: Option<Py<PyAny>>,
}

impl Stored {
    pub(super) fn new(body: Bytes) -> Self {
        Self { body, first: None }
    }
}

#[pymethods]
impl Stored {
    #[getter(body)]
    fn read<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.body)
    }
}
