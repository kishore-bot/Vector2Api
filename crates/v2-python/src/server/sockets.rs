//! Sockets and caller rates that a supervisor makes for its workers, and the
//! end of a worker.

use std::net::SocketAddr;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
#[cfg(target_os = "linux")]
use rustix::process::{Signal, set_parent_process_death_signal};

use crate::wake::{Fd, tcp_into_raw, udp_into_raw};

pub(super) fn parse(addr: &str) -> PyResult<SocketAddr> {
    addr.parse()
        .map_err(|_| PyValueError::new_err(format!("{addr} is not an IP address and port")))
}

/// Opens one socket per worker on the same port. The caller owns them.
#[pyfunction]
pub(crate) fn open_group(addr: &str, count: usize) -> PyResult<Vec<Fd>> {
    let sockets = v2_transport::open_group(parse(addr)?, count)?;
    Ok(sockets.into_iter().map(udp_into_raw).collect())
}

/// Opens one listening TCP socket per worker on the same port. The caller owns them.
#[pyfunction]
pub(crate) fn open_tcp_group(addr: &str, count: usize) -> PyResult<Vec<Fd>> {
    let sockets = v2_transport::open_tcp_group(parse(addr)?, count)?;
    Ok(sockets.into_iter().map(tcp_into_raw).collect())
}

/// Creates empty, inherited caller-rate shards for a Linux worker group.
#[pyfunction]
pub(crate) fn open_route_rates() -> PyResult<Vec<Fd>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::IntoRawFd;
        Ok(v2_transport::shared_rates::create()?
            .into_iter()
            .map(IntoRawFd::into_raw_fd)
            .collect())
    }
    #[cfg(not(target_os = "linux"))]
    Err(PyValueError::new_err("Shared caller rates need Linux"))
}

/// This process gets SIGTERM when its parent ends, however that happens.
/// Only Linux can do that. Elsewhere the parent must stop its workers itself.
#[cfg(target_os = "linux")]
#[pyfunction]
pub(crate) fn end_with_parent() -> PyResult<()> {
    set_parent_process_death_signal(Some(Signal::TERM)).map_err(|e| std::io::Error::from(e).into())
}

#[cfg(not(target_os = "linux"))]
#[pyfunction]
pub(crate) fn end_with_parent() -> PyResult<()> {
    Ok(())
}
