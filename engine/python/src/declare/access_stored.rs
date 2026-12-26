//! `Access(stored=StoredRoles())`: what the code says when roles are stored. The
//! module `roles` gets it through `engine.access/1`.

use pyo3::prelude::*;

use crate::errors::stop;

/// The permission for changing stored roles.
pub(super) const MANAGE: &str = "access:manage";

/// The part of `Access` that stored roles can never change.
pub(crate) struct StoredCode {
    /// How often a worker looks for changes.
    pub refresh_ms: u32,
    /// The roles of the code: name, then permissions.
    pub roles: Vec<(String, Vec<String>)>,
    /// Every permission that the code knows. A stored role can have no other.
    pub known: Vec<String>,
}

/// `stored=` of an `Access`: nothing, or the refresh time in milliseconds.
pub(super) fn refresh(stored: &Bound<'_, PyAny>) -> PyResult<Option<u32>> {
    if stored.is_none() {
        return Ok(None);
    }
    // The class, not the object: no property of a foreign object runs.
    if !stored.get_type().hasattr("__vector_stored__")? {
        stop!("Access(stored=...) takes StoredRoles() of vector2.roles");
    }
    let seconds: f64 = stored.getattr("refresh")?.extract()?;
    if !(1.0..=300.0).contains(&seconds) {
        stop!("StoredRoles(refresh=...) is from 1 to 300 seconds");
    }
    Ok(Some((seconds * 1000.0) as u32))
}
