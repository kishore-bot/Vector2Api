//! Finds the files of the app for Python's import, and runs those with a listed library.

use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::now;
use crate::host::Libraries;

/// Stands just before Python's own `PathFinder` and gives what that one finds, so every
/// other finder keeps its turn.
#[pyclass(module = "vector2._engine", frozen)]
struct Finder {
    path_finder: Py<PyAny>,
    source_loader: Py<PyAny>,
    libraries: Libraries,
}

/// Once for each process: the list may change, the finder asks for it each time.
pub(super) fn install(py: Python<'_>) -> PyResult<()> {
    let finders = py.import("sys")?.getattr("meta_path")?;
    let machinery = py.import("importlib.machinery")?;
    let path_finder = machinery.getattr("PathFinder")?;
    let mut place = finders.len()?;
    for (at, finder) in finders.try_iter()?.enumerate() {
        let finder = finder?;
        if finder.is_instance_of::<Finder>() {
            return Ok(());
        }
        if finder.is(&path_finder) {
            place = at;
        }
    }
    let ours = Finder {
        path_finder: path_finder.unbind(),
        source_loader: machinery.getattr("SourceFileLoader")?.unbind(),
        libraries: Libraries::of(py)?,
    };
    finders.call_method1("insert", (place, ours))?;
    Ok(())
}

#[pymethods]
impl Finder {
    #[pyo3(signature = (name, path = None, target = None))]
    fn find_spec<'py>(
        &self,
        py: Python<'py>,
        name: Bound<'py, PyAny>,
        path: Option<Bound<'py, PyAny>>,
        target: Option<Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let spec = self.path_finder.bind(py).call_method1("find_spec", (name, path, target))?;
        let Some(listed) = now().filter(|_| !spec.is_none()) else { return Ok(spec) };
        let loader = spec.getattr("loader")?;
        // Another loader has its own way to run a file.
        if !loader.get_type().is(self.source_loader.bind(py)) {
            return Ok(spec);
        }
        let file: String = loader.getattr("path")?.extract()?;
        if !self.libraries.has(&file) && std::fs::read(&file).is_ok_and(|source| listed.named_in(&source)) {
            loader.setattr("exec_module", Run { loader: loader.clone().unbind(), file })?;
        }
        Ok(spec)
    }
}

/// `loader.exec_module` of one file.
#[pyclass(module = "vector2._engine", frozen)]
struct Run {
    loader: Py<PyAny>,
    file: String,
}

#[pymethods]
impl Run {
    fn __call__(&self, module: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = module.py();
        // Read again: it may have been saved since it was found.
        let source = std::fs::read(&self.file)?;
        if super::run(module, &source, &self.file)? {
            return Ok(());
        }
        let loader = self.loader.bind(py);
        loader.get_type().call_method("exec_module", (loader, module), None::<&Bound<'_, PyDict>>)?;
        Ok(())
    }
}
