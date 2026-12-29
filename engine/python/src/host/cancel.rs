//! The done callback of a module ask: when the asyncio future is cancelled, the
//! call in the module is cancelled too. An answer that comes later is dropped.

use std::sync::Mutex;

use pyo3::prelude::*;
use v2_loader::Cancel;

/// Runs when the future of `module_ask` ends. Only a cancelled future cancels.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Dropped {
    cancel: Mutex<Option<Cancel>>,
}

impl Dropped {
    pub(crate) fn new(cancel: Cancel) -> Self {
        Self {
            cancel: Mutex::new(Some(cancel)),
        }
    }
}

#[pymethods]
impl Dropped {
    fn __call__(&self, future: &Bound<'_, PyAny>) -> PyResult<()> {
        let taken = self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(cancel) = taken
            && future.call_method0("cancelled")?.is_truthy()?
        {
            cancel.cancel();
        }
        Ok(())
    }
}
