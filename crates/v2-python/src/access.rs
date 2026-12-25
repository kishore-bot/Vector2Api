//! The roles of the callers, as Python fills them in. See `v2_core::access`.

use std::sync::Arc;
use std::time::Duration;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use v2_core::access::names;
use v2_core::{AccessTable, Roles, valid_permission};

/// Shared by all routes of a server. Refuses every caller until the first `replace`.
#[pyclass(module = "vector2._native", name = "Roles", frozen)]
#[derive(Default)]
pub(crate) struct RoleTable(pub(crate) Arc<AccessTable>);

#[pymethods]
impl RoleTable {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    /// Uses these roles from now on. `named` is each role with its permissions, for role names
    /// in a token. `members` is (tenant, user, index in `sets`) for the stored ones. After
    /// `fresh` seconds without `replace` or `keep` nobody gets in. None: they never change.
    fn replace(
        &self,
        py: Python<'_>,
        named: Vec<(String, Vec<String>)>,
        sets: Vec<Vec<String>>,
        members: Vec<(String, String, usize)>,
        fresh: Option<f64>,
    ) -> PyResult<()> {
        let fresh = fresh.map(seconds).transpose()?;
        let known = named.iter().map(|(_, names)| names).chain(&sets).flatten();
        if !known.into_iter().all(|name| valid_permission(name)) {
            return Err(PyValueError::new_err(
                "check the permission names of the roles",
            ));
        }
        // Building a large table must not hold up the other threads of Python.
        py.detach(|| {
            let mut roles = Roles::default();
            for (name, permissions) in &named {
                roles.name(name, permissions);
            }
            let sets: Vec<_> = sets.iter().map(|set| names(set)).collect();
            for (tenant, user, set) in &members {
                let set = sets
                    .get(*set)
                    .ok_or_else(|| PyValueError::new_err("a member has no such set"))?;
                roles.member(tenant, user, set.clone());
            }
            self.0.replace(roles, fresh);
            Ok(())
        })
    }

    /// The roles did not change: they count for another `fresh` seconds.
    fn keep(&self, fresh: f64) -> PyResult<()> {
        self.0.keep(seconds(fresh)?);
        Ok(())
    }

    /// Everything that a caller with these names in the token may do now. None when
    /// the roles are too old to say.
    fn permissions(&self, tenant: &str, user: &str, claimed: Vec<String>) -> Option<Vec<String>> {
        let access = self.0.of(tenant, user, &claimed).ok()?;
        Some(access.permissions.into_iter().map(String::from).collect())
    }
}

fn seconds(value: f64) -> PyResult<Duration> {
    Duration::try_from_secs_f64(value)
        .map_err(|_| PyValueError::new_err("the seconds must be 0 or more"))
}
