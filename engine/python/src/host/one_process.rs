//! `vector2 run` with one worker: no supervisor is there to end it.

use pyo3::prelude::*;

use super::server::Server;

/// Says where the server listens, and sees to it that a stop comes to an end.
#[pyfunction]
pub(crate) fn alone(server: &Bound<'_, Server>) -> PyResult<()> {
    let server = server.get();
    #[cfg(unix)]
    v2_server::last_end::watch(server.drain)?;
    println!("listening on {}", server.url());
    Ok(())
}
