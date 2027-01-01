//! One worker: this system cannot hand sockets to other processes as Unix can.
//! `workers.rs` is the other half, with the same names.

use std::convert::Infallible;
use std::net::{TcpListener, UdpSocket};
use std::sync::Arc;

use pyo3::prelude::*;
use v2_config::ServerSettings;
use v2_dpop::Replay;
use v2_security::RateStore;
use v2_transport::Seat;

use crate::errors::stop;

/// A worker's share of the sockets. Never made here.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Shared(Infallible);

/// What a server takes from a `Shared`.
pub(super) struct Taken {
    pub seat: Seat,
    pub udp: UdpSocket,
    pub tcp: Option<TcpListener>,
    pub rates: Option<Arc<dyn RateStore>>,
    pub replay: Option<(Replay, [u8; 32])>,
}

impl Shared {
    pub(super) fn take(&self) -> PyResult<Taken> {
        match self.0 {}
    }
}

#[pymethods]
impl Shared {
    fn announce(&self) {
        match self.0 {}
    }
}

/// More than one worker is refused.
pub(super) fn run_seat(
    _: Python<'_>,
    count: u16,
    _: &ServerSettings,
    _rates: bool,
    _replay: bool,
    _drain: std::time::Duration,
) -> PyResult<Option<Py<Shared>>> {
    if count < 2 {
        return Ok(None);
    }
    stop!(
        "vector.toml [server]: workers = {count} needs Linux, because the workers share one \
         port. Set workers = 1 on this system."
    )
}
