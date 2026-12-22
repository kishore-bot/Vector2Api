//! PyO3 control surface for the live native token verifier.

use std::sync::Arc;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use v2_core::{Identity, IdentityAuthenticator};

use crate::jwt::Verifier;

impl IdentityAuthenticator for Verifier {
    fn verify(&self, token: &[u8]) -> Option<Identity> {
        Verifier::verify(self, token)
    }
}

#[pyclass(module = "vector2._native")]
pub(crate) struct Oidc(pub(crate) Arc<Verifier>);

#[pymethods]
impl Oidc {
    #[new]
    #[pyo3(signature = (issuer, audience, algorithms, clock_skew, max_age, tenant_claim, user_claim, permissions_claim = "permissions"))]
    #[allow(clippy::too_many_arguments)] // follows the Python settings interface
    fn new(
        issuer: String,
        audience: String,
        algorithms: Vec<String>,
        clock_skew: u64,
        max_age: u64,
        tenant_claim: String,
        user_claim: String,
        permissions_claim: &str,
    ) -> PyResult<Self> {
        Verifier::new(
            issuer,
            audience,
            algorithms,
            clock_skew,
            max_age,
            [tenant_claim, user_claim, permissions_claim.to_owned()],
        )
        .map(|verifier| Self(Arc::new(verifier)))
        .map_err(PyValueError::new_err)
    }

    /// Installs a newly fetched key set.
    fn replace(&self, jwks: &[u8]) -> PyResult<()> {
        self.0.replace(jwks).map_err(PyValueError::new_err)
    }

    /// Takes the pending signal to refresh the key set.
    fn take_refresh(&self) -> bool {
        self.0.take_refresh()
    }

    /// Verifies an access token for another transport using the same configured resource.
    fn authenticate(&self, token: &[u8]) -> Option<(String, String, Vec<String>)> {
        let identity = self.0.verify(token)?;
        Some((identity.tenant, identity.user_id, identity.permissions))
    }
}
