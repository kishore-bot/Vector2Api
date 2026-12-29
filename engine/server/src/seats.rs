//! The sockets and counters that a supervisor gives each worker. They reach
//! the worker as inherited file descriptors; their numbers are in the
//! environment.

use std::fs::File;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

#[cfg(target_os = "linux")]
use rustix::process::{Signal, getppid, set_parent_process_death_signal};
#[cfg(target_os = "linux")]
use v2_transport::{shared_rates, shared_replay};
use v2_transport::{Seat, open_group, open_tcp_group};

/// `udp,tcp,index,count,supervisor pid,ready`. `tcp` is -1 when TCP is off.
pub const SEAT: &str = "VECTOR2_SEAT";
/// The descriptors of the shared rate counters, comma separated.
pub const RATE_FDS: &str = "VECTOR2_RATE_FDS";
/// The descriptors of the shared DPoP replay store, comma separated.
pub const REPLAY_FDS: &str = "VECTOR2_REPLAY_FDS";

/// Tries this many ports when the wanted one is 0 and TCP needs the same port.
const PORT_TRIES: usize = 8;

/// What a supervisor opens before it starts a worker.
pub struct Group {
    pub addr: SocketAddr,
    /// One socket per seat, in the order of the seats.
    pub udp: Vec<UdpSocket>,
    /// One per seat, or none when TCP is off.
    pub tcp: Vec<TcpListener>,
    /// The rate counters, or none when no route has a rate.
    pub rates: Vec<File>,
    /// The used DPoP proofs, or none when the app takes no bound tokens.
    pub replay: Vec<File>,
}

/// Opens the sockets of `count` seats on `wanted`, and the counters when
/// `rates` is set. Port 0 picks a free port.
///
/// # Errors
/// The port is taken, or the system cannot open the sockets. Several seats
/// need Linux.
pub fn open(wanted: SocketAddr, count: usize, tcp: bool, rates: bool, replay: bool) -> io::Result<Group> {
    let tries = if tcp && wanted.port() == 0 {
        PORT_TRIES
    } else {
        1
    };
    let mut attempt = 1;
    let (addr, udp, tcp_group) = loop {
        let udp = open_group(wanted, count)?;
        let addr = udp[0].local_addr()?;
        let found = match tcp {
            true => open_tcp_group(addr, count),
            false => Ok(Vec::new()),
        };
        match found {
            Ok(tcp_group) => break (addr, udp, tcp_group),
            // With port 0 the system may pick a UDP port that TCP already
            // uses. Then another one is tried.
            Err(error) if attempt == tries => return Err(error),
            Err(_) => attempt += 1,
        }
    };
    let rates = match rates {
        true => create_rates()?,
        false => Vec::new(),
    };
    let replay = match replay {
        true => create_replay()?,
        false => Vec::new(),
    };
    Ok(Group {
        addr,
        udp,
        tcp: tcp_group,
        rates,
        replay,
    })
}

#[cfg(target_os = "linux")]
fn create_rates() -> io::Result<Vec<File>> {
    shared_rates::create()
}

#[cfg(not(target_os = "linux"))]
fn create_rates() -> io::Result<Vec<File>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "shared rate limits need Linux",
    ))
}

#[cfg(target_os = "linux")]
fn create_replay() -> io::Result<Vec<File>> {
    shared_replay::create()
}

#[cfg(not(target_os = "linux"))]
fn create_replay() -> io::Result<Vec<File>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "several workers with DPoP need Linux"))
}

/// The value of `SEAT` for one worker.
pub fn seat_value(
    udp: RawFd,
    tcp: Option<RawFd>,
    seat: Seat,
    supervisor: u32,
    ready: RawFd,
) -> String {
    let tcp = tcp.unwrap_or(-1);
    format!(
        "{udp},{tcp},{},{},{supervisor},{ready}",
        seat.index, seat.count
    )
}

/// What a worker gets from its supervisor. The worker owns all of it.
pub struct Given {
    pub seat: Seat,
    pub udp: UdpSocket,
    pub tcp: Option<TcpListener>,
    pub rates: Vec<OwnedFd>,
    pub replay: Vec<OwnedFd>,
    /// Written to once the worker serves. See `announce`.
    pub ready: File,
}

/// Takes the seat of this process out of the environment, or None when there
/// is none. The seat is removed at once, so that programs started by the app
/// do not see it.
///
/// # Errors
/// The seat is broken, or the supervisor is already gone.
pub fn take_from_env() -> io::Result<Option<Given>> {
    let Some(value) = std::env::var_os(SEAT) else {
        return Ok(None);
    };
    let rates = std::env::var_os(RATE_FDS).unwrap_or_default();
    let replay = std::env::var_os(REPLAY_FDS).unwrap_or_default();
    // SAFETY: this runs once at the start of a worker, before the app reads
    // its environment. The variables are not read again after this.
    unsafe {
        std::env::remove_var(SEAT);
        std::env::remove_var(RATE_FDS);
        std::env::remove_var(REPLAY_FDS);
    }
    let fields = numbers(&value.to_string_lossy())?;
    let &[udp, tcp, index, count, supervisor, ready] = fields.as_slice() else {
        return Err(broken("the seat has 6 fields"));
    };
    #[cfg(target_os = "linux")]
    end_with_parent(supervisor)?;
    #[cfg(not(target_os = "linux"))]
    let _ = supervisor;
    let seat = Seat::new(to_index(index)?, to_index(count)?).ok_or_else(|| broken("bad seat"))?;
    let rates = numbers(&rates.to_string_lossy())?
        .into_iter()
        .map(own)
        .collect::<io::Result<Vec<_>>>()?;
    let replay = numbers(&replay.to_string_lossy())?.into_iter().map(own).collect::<io::Result<Vec<_>>>()?;
    let udp = UdpSocket::from(own(udp)?);
    let tcp = match tcp {
        -1 => None,
        fd => Some(TcpListener::from(own(fd)?)),
    };
    let ready = File::from(own(ready)?);
    Ok(Some(Given {
        seat,
        udp,
        tcp,
        rates,
        replay,
        ready,
    }))
}

/// Tells the supervisor that this worker serves. Called once.
pub fn announce(ready: File) {
    // Only the supervisor reads it. If it has gone, the worker ends anyway.
    let _ = (&ready).write_all(b"1");
}

/// A worker must not outlive its supervisor: it would hold the port.
#[cfg(target_os = "linux")]
fn end_with_parent(supervisor: i64) -> io::Result<()> {
    set_parent_process_death_signal(Some(Signal::TERM)).map_err(io::Error::from)?;
    let parent = getppid().map(|pid| i64::from(pid.as_raw_nonzero().get()));
    match parent == Some(supervisor) {
        true => Ok(()),
        false => Err(io::Error::other("the supervisor of this worker is gone")),
    }
}

fn numbers(text: &str) -> io::Result<Vec<i64>> {
    text.split(',')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().map_err(|_| broken("a number is not one")))
        .collect()
}

fn to_index(number: i64) -> io::Result<usize> {
    usize::try_from(number).map_err(|_| broken("a seat number is negative"))
}

/// Makes the descriptor an owned one. It was inherited, so it is ours.
fn own(number: i64) -> io::Result<OwnedFd> {
    let fd = RawFd::try_from(number).map_err(|_| broken("a descriptor is out of range"))?;
    if fd < 0 {
        return Err(broken("a descriptor is negative"));
    }
    // SAFETY: the supervisor passed this descriptor to this process, and
    // nothing else in the process owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    // The app's own programs must not inherit it.
    rustix::io::fcntl_setfd(&owned, rustix::io::FdFlags::CLOEXEC).map_err(io::Error::from)?;
    Ok(owned)
}

fn broken(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{why}: the worker was not started by its supervisor"),
    )
}
