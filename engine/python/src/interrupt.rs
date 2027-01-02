//! A Ctrl+C while an app is declared. Python hands it to whatever step comes next, and
//! many of those steps read an error as "this class does not have that", so the
//! interrupt would be lost or told as a mistake of the app. It waits until `App(...)` is
//! made, which takes milliseconds. A second one does not wait.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pyo3::exceptions::PyValueError;
use pyo3::intern;
use pyo3::prelude::*;

/// Stands in for the usual handler of Ctrl+C.
#[pyclass(frozen, module = "vector2._engine")]
struct Noted {
    came: AtomicBool,
    usual: Py<PyAny>,
}

#[pymethods]
impl Noted {
    fn __call__(&self, py: Python<'_>, number: i32, frame: Py<PyAny>) -> PyResult<()> {
        if self.came.swap(true, Relaxed) {
            self.usual.call1(py, (number, frame))?;
        }
        Ok(())
    }
}

/// Runs `work`, and raises a Ctrl+C that came meanwhile after it.
///
/// # Errors
/// The one of `work`, or the interrupt.
pub(crate) fn after<T>(py: Python<'_>, work: impl FnOnce() -> PyResult<T>) -> PyResult<T> {
    let signal = py.import(intern!(py, "signal"))?;
    let number = signal.getattr(intern!(py, "SIGINT"))?;
    let usual = signal.call_method1(intern!(py, "getsignal"), (&number,))?;
    // Another handler, such as the one of an event loop, raises nothing in the middle.
    if !usual.is(&signal.getattr(intern!(py, "default_int_handler"))?) {
        return work();
    }
    let noted = Bound::new(py, Noted { came: AtomicBool::new(false), usual: usual.clone().unbind() })?;
    let set = |handler: &Bound<'_, PyAny>| signal.call_method1(intern!(py, "signal"), (&number, handler)).map(drop);
    match set(noted.as_any()) {
        // Not the main thread: no interrupt comes here.
        Err(error) if error.is_instance_of::<PyValueError>(py) => return work(),
        done => done?,
    }
    let made = work();
    // A Ctrl+C that waits is taken by this very call, before it changes the handler. So
    // when it fails, it is done once more.
    if let Err(error) = set(&usual) {
        set(&usual)?;
        return Err(error);
    }
    if noted.get().came.load(Relaxed) {
        usual.call1((&number, py.None()))?;
    }
    made
}
