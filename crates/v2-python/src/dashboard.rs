//! Python gateway to the Ratatui dashboard.

use std::io;

use pyo3::prelude::*;

/// Draw one text snapshot without opening a terminal session.
#[pyfunction]
pub(crate) fn draw_dashboard(json: &str, view: usize, width: u16, height: u16) -> PyResult<String> {
    v2_dashboard::snapshot(json, view, width, height).map_err(Into::into)
}

/// Run the terminal and obtain bounded snapshots from the local Python reader.
#[pyfunction]
pub(crate) fn run_dashboard(py: Python<'_>, fetch: Py<PyAny>, view: usize) -> PyResult<()> {
    py.detach(move || {
        v2_dashboard::run(
            || {
                Python::attach(|py| fetch.call0(py)?.extract::<String>(py))
                    .map_err(|_| io::Error::other("Cannot read the dashboard snapshot"))
            },
            view,
        )
    })
    .map_err(Into::into)
}
