//! Process-local runtime stack collection for the development worker.

use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use v2_core::profile::{self, StartError};

#[pyfunction]
#[pyo3(signature = (duration_seconds = 30.0))]
pub(crate) fn start_profile(duration_seconds: f64) -> PyResult<()> {
    let invalid =
        || PyValueError::new_err("native profile duration must be above 0 and at most 60 seconds");
    let duration = Duration::try_from_secs_f64(duration_seconds).map_err(|_| invalid())?;
    profile::start(duration).map_err(|error| match error {
        StartError::Duration => invalid(),
        StartError::Busy => PyRuntimeError::new_err("stop the active native profile first"),
    })
}

#[pyfunction]
pub(crate) fn stop_profile() -> Vec<(Vec<String>, u32)> {
    profile::stop()
}
