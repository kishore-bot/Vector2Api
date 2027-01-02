//! Several workers on one port: this process starts them, or it is one.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::net::{TcpListener, UdpSocket};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PySystemExit};
use pyo3::prelude::*;
use v2_config::ServerSettings;
use v2_dpop::Replay;
use v2_security::RateStore;
use v2_server::address;
use v2_server::seats::{self, Given, RATE_FDS, REPLAY_FDS, SEAT, take_from_env};
use v2_server::workers::{Plan, supervise};
use v2_transport::Seat;

use crate::errors::{from_core, stop};

/// A worker's share of the sockets. The server takes it once, and the
/// worker says it serves when the port is open.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Shared {
    pending: Mutex<Option<Pending>>,
    ready: Mutex<Option<File>>,
}

struct Pending {
    seat: Seat,
    udp: UdpSocket,
    tcp: Option<TcpListener>,
    rates: Vec<OwnedFd>,
    replay: Vec<OwnedFd>,
}

/// What a server takes from a `Shared`.
pub(super) struct Taken {
    pub seat: Seat,
    pub udp: UdpSocket,
    pub tcp: Option<TcpListener>,
    /// None when no route has a rate limit.
    pub rates: Option<Arc<dyn RateStore>>,
    /// The used DPoP proofs of all workers and their nonce key.
    pub replay: Option<(Replay, [u8; 32])>,
}

impl Shared {
    fn new(given: Given) -> Self {
        let Given {
            seat,
            udp,
            tcp,
            rates,
            replay,
            ready,
        } = given;
        Self {
            pending: Mutex::new(Some(Pending {
                seat,
                udp,
                tcp,
                rates,
                replay,
            })),
            ready: Mutex::new(Some(ready)),
        }
    }

    /// Gives the sockets to the server. Only the first call gets them.
    pub(super) fn take(&self) -> PyResult<Taken> {
        let pending = lock(&self.pending).take();
        let Pending {
            seat,
            udp,
            tcp,
            rates,
            replay,
        } = pending.ok_or_else(|| {
            PyRuntimeError::new_err("this worker's sockets were already given to a server")
        })?;
        let rates = match rates.is_empty() {
            true => None,
            false => Some(shared_counters(&rates)?),
        };
        let replay = match replay.is_empty() {
            true => None,
            false => Some(shared_proofs(&replay)?),
        };
        Ok(Taken {
            seat,
            udp,
            tcp,
            rates,
            replay,
        })
    }
}

#[pymethods]
impl Shared {
    /// Tells the supervisor that this worker serves. Call once the port is open.
    fn announce(&self) {
        if let Some(ready) = lock(&self.ready).take() {
            seats::announce(ready);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reopens the inherited counters. Each worker gets its own file descriptions.
#[cfg(target_os = "linux")]
fn shared_counters(rates: &[OwnedFd]) -> io::Result<Arc<dyn RateStore>> {
    let fds: Vec<RawFd> = rates.iter().map(AsRawFd::as_raw_fd).collect();
    v2_transport::shared_rates::open(&fds)
}

#[cfg(not(target_os = "linux"))]
fn shared_counters(_: &[OwnedFd]) -> io::Result<Arc<dyn RateStore>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "shared rate limits need Linux",
    ))
}

#[cfg(target_os = "linux")]
fn shared_proofs(replay: &[OwnedFd]) -> io::Result<(Replay, [u8; 32])> {
    let fds: Vec<RawFd> = replay.iter().map(AsRawFd::as_raw_fd).collect();
    v2_transport::shared_replay::open(&fds)
}

#[cfg(not(target_os = "linux"))]
fn shared_proofs(_: &[OwnedFd]) -> io::Result<(Replay, [u8; 32])> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "several workers with DPoP need Linux"))
}

/// What `[server] workers` asks for, when it is more than one.
///
/// A worker gets its seat from the environment and serves with it. Any other
/// process starts the workers and then ends with their code, so this does not
/// return for it.
pub(super) fn run_seat(
    py: Python<'_>,
    count: u16,
    server: &ServerSettings,
    rates: bool,
    replay: bool,
    drain: Duration,
) -> PyResult<Option<Py<Shared>>> {
    if count < 2 {
        return Ok(None);
    }
    if let Some(given) = take_from_env()? {
        // Python has a copy of its own, and gives it to programs that it starts.
        let environ = py.import("os")?.getattr("environ")?;
        for name in [SEAT, RATE_FDS, REPLAY_FDS] {
            environ.call_method1("pop", (name, py.None()))?;
        }
        return Ok(Some(Py::new(py, Shared::new(given))?));
    }
    if !cfg!(target_os = "linux") {
        stop!(
            "vector.toml [server]: workers = {count} needs Linux, because the workers share one \
             port. Set workers = 1 on this system."
        );
    }
    let argv: Vec<String> = py.import("sys")?.getattr("orig_argv")?.extract()?;
    let program: String = py.import("sys")?.getattr("executable")?.extract()?;
    if argv.len() < 2 {
        stop!("run(workers=...) needs a program file, not an interactive session");
    }
    let wanted = address(server).map_err(from_core)?;
    let plan = Plan {
        host: server.host.clone(),
        address: wanted,
        count: usize::from(count),
        tcp: server.http_tcp,
        rates,
            replay,
        drain,
        program: PathBuf::from(program),
        args: argv[1..].iter().map(OsString::from).collect(),
    };
    let code = py.detach(move || supervise(plan))?;
    Err(PySystemExit::new_err(code))
}
