//! The certificate of `vector dev`.

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use rcgen::{CertificateParams, DnType, KeyPair, date_time_ymd};

type Day = (i32, u8, u8);

/// A new key and a certificate for it that it signed itself, both as PEM.
#[pyfunction]
pub(crate) fn dev_certificate(
    names: Vec<String>,
    first: Day,
    last: Day,
) -> PyResult<(String, String)> {
    make(names, first, last).map_err(|e| PyRuntimeError::new_err(e.to_string()))
}

fn make(names: Vec<String>, first: Day, last: Day) -> Result<(String, String), rcgen::Error> {
    let mut params = CertificateParams::new(names)?;
    params.not_before = date_time_ymd(first.0, first.1, first.2);
    params.not_after = date_time_ymd(last.0, last.1, last.2);
    params
        .distinguished_name
        .push(DnType::CommonName, "vector dev");
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem()))
}
