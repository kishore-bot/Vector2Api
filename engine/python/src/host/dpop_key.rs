//! `vector2.testing.DpopKey`: the key of a client in a test, and its proofs.

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use v2_dpop::{Claims, ClientKey};

/// A P-256 key that makes DPoP proofs (RFC 9449). It stays in Rust: nothing
/// gives the private part to Python.
#[pyclass(frozen, module = "vector2.testing")]
pub(crate) struct DpopKey(ClientKey);

#[pymethods]
impl DpopKey {
    #[new]
    fn new() -> PyResult<Self> {
        ClientKey::new().map(Self).ok_or_else(|| PyRuntimeError::new_err("the system gives no random numbers"))
    }

    /// The `jkt` of a token that is bound to this key.
    #[getter]
    fn thumbprint(&self) -> String {
        self.0.thumbprint()
    }

    /// The value of the header `DPoP` for one request. `url` is the whole address
    /// without the query; `token` the access token that goes with it. `seconds`
    /// moves `iat` away from the clock of the test.
    #[pyo3(signature = (method, url, *, token = None, nonce = None, seconds = 0))]
    fn proof(
        &self,
        method: &str,
        url: &str,
        token: Option<&str>,
        nonce: Option<&str>,
        seconds: i64,
    ) -> PyResult<String> {
        let since = v2_loader::test_now().duration_since(std::time::UNIX_EPOCH);
        let now = since.map_or(0, |past| i64::try_from(past.as_secs()).unwrap_or(i64::MAX));
        let claims = Claims {
            method,
            url,
            token: token.map(str::as_bytes),
            nonce,
            now: now.saturating_add(seconds),
        };
        self.0.proof(&claims).ok_or_else(|| PyValueError::new_err("the proof could not be signed"))
    }
}
