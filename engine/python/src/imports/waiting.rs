//! The names that wait, on a Python without lazy imports. The file gets a dict of its own
//! as `__builtins__`: Python asks it for every name that the file does not have. It runs
//! the import, and from then on the file has the name as any other.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use pyo3::exceptions::{PyAttributeError, PyImportError, PyKeyError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

/// The builtins of one file. Those of Python are asked each time: a test may change them.
#[pyclass(module = "vector2._engine", extends = PyDict, frozen)]
pub(super) struct Waiting {
    /// The names of the file.
    home: Py<PyDict>,
    builtins: Py<PyDict>,
    /// The name that each import gives, and its code.
    imports: Vec<(String, Py<PyAny>)>,
    /// The imports that were reached and not used, by the name they give.
    names: Mutex<HashMap<String, Vec<usize>>>,
}

impl Waiting {
    /// No file can have a name such as this.
    pub(super) const REACHED: &str = "@reached";

    /// Puts it in place, before the file runs.
    pub(super) fn begin(home: &Bound<'_, PyDict>, imports: Vec<(String, Py<PyAny>)>) -> PyResult<()> {
        let py = home.py();
        let builtins = py.import("builtins")?.dict().unbind();
        let this = Self { home: home.clone().unbind(), builtins, imports, names: Mutex::default() };
        let this = Bound::new(py, this)?;
        this.set_item(Self::REACHED, this.getattr("reached")?)?;
        home.set_item("__getattr__", this.getattr("outside")?)?;
        home.set_item("__builtins__", this)
    }

    fn waits(&self, name: &str) -> Option<Vec<usize>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    /// Runs what gives this name. None: nothing does.
    fn load<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(imports) = self.waits(name) else { return Ok(None) };
        let home = self.home.bind(py);
        let scratch = PyDict::new(py);
        // `check --imports` knows by this that it is not the file itself.
        scratch.set_item(Self::REACHED, true)?;
        for key in ["__name__", "__package__", "__spec__", "__file__"] {
            if let Some(value) = home.get_item(key)? {
                scratch.set_item(key, value)?;
            }
        }
        for at in imports {
            // The lock is not held: an import may take long, and may come here again.
            if let Err(error) = py.import("builtins")?.getattr("exec")?.call1((&self.imports[at].1, &scratch)) {
                return Err(match error.is_instance_of::<PyKeyError>(py) {
                    // Python would take it for "this name is not defined".
                    true => {
                        let said = PyImportError::new_err(format!("{name} cannot be loaded: {error}"));
                        said.set_cause(py, Some(error));
                        said
                    }
                    false => error,
                });
            }
        }
        let value = scratch.get_item(name)?;
        let first = self.names.lock().unwrap_or_else(PoisonError::into_inner).remove(name).is_some();
        // Another thread was faster: its value may have been changed since.
        if !first && let Some(value) = home.get_item(name)? {
            return Ok(Some(value));
        }
        if let Some(value) = &value {
            home.set_item(name, value)?;
        }
        Ok(value)
    }
}

#[pymethods]
impl Waiting {
    fn __missing__<'py>(&self, name: Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let py = name.py();
        if let Ok(text) = name.cast::<PyString>()
            && let Some(value) = self.load(py, text.to_str()?)?
        {
            return Ok(value);
        }
        match self.builtins.bind(py).get_item(&name)? {
            Some(value) => Ok(value),
            None => Err(PyKeyError::new_err(name.unbind())),
        }
    }

    /// The file came to this import.
    fn reached(&self, py: Python<'_>, at: usize) -> PyResult<()> {
        let Some((name, _)) = self.imports.get(at) else { return Ok(()) };
        // The name is the import from here on, whatever it was above.
        let home = self.home.bind(py);
        if home.contains(name)? {
            home.del_item(name)?;
        }
        self.names.lock().unwrap_or_else(PoisonError::into_inner).entry(name.clone()).or_default().push(at);
        Ok(())
    }

    /// `__getattr__` of the file: another file asks for a name of it.
    fn outside<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
        if name == "__all__" {
            // `from file import *` takes every name that is there after this question.
            let all: Vec<String> =
                self.names.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
            for one in all {
                self.load(py, &one)?;
            }
        } else if let Some(value) = self.load(py, name)? {
            return Ok(value);
        }
        let file = self.home.bind(py).get_item("__name__")?;
        let file = file.map_or_else(String::new, |file| file.to_string());
        Err(PyAttributeError::new_err(format!("module '{file}' has no attribute '{name}'")))
    }
}
