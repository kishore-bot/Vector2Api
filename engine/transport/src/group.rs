//! Several server processes on one UDP port.
//!
//! QUIC has no fixed pair of addresses: a client can change its network and go
//! on with the same connection. So the kernel must not pick the process by the
//! client's address, as it does by default. Here it picks by the connection ID
//! in the packet. Each process puts its number into the first byte of the IDs
//! that it gives out, and a small filter in the kernel reads that byte.
//!
//! TCP (HTTP/1.1 and HTTP/2) needs no filter: a connection belongs to one pair
//! of addresses, and the kernel spreads new ones over the listening sockets.

use std::io;
use std::net::{SocketAddr, TcpListener, UdpSocket};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::time::Duration;

use quinn::{ConnectionId, ConnectionIdGenerator};
use quinn_proto::InvalidCid;
use ring::rand::{SecureRandom, SystemRandom};
#[cfg(unix)]
use socket2::{Domain, Protocol, SockRef, Socket, Type};

use crate::http3::bind;

/// More processes would make the numbers in the first byte too uneven.
pub const MAX_SEATS: usize = 64;

/// Length of the connection IDs that a server gives out.
const ID_LEN: usize = 8;

/// The place of one process in a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seat {
    pub index: usize,
    pub count: usize,
}

impl Seat {
    /// `None` when the numbers make no sense.
    pub fn new(index: usize, count: usize) -> Option<Self> {
        (index < count && count <= MAX_SEATS).then_some(Self { index, count })
    }
}

/// Opens `count` sockets on one port, in the order of the seats. Port 0 picks a
/// free one.
///
/// The process that calls this must keep all of them open for as long as the
/// group lives. When one closes, the kernel gives its place to another socket.
pub fn open_group(addr: SocketAddr, count: usize) -> io::Result<Vec<UdpSocket>> {
    if count == 0 || count > MAX_SEATS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a group has 1 to {MAX_SEATS} processes, not {count}"),
        ));
    }
    // The kernel routes packets to the sockets of a group only on Linux (the
    // BPF filter below). Elsewhere a group of one is the only thing we can do.
    #[cfg(not(target_os = "linux"))]
    if count > 1 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "several processes on one UDP port need Linux",
        ));
    }
    // The first one takes the port alone. So a second server on the same port
    // is refused, and does not silently take a part of the clients.
    let first = bind(addr, false)?;
    let addr = first.local_addr()?;
    #[cfg(unix)]
    SockRef::from(&first).set_reuse_port(true)?;
    let mut group = vec![first];
    for _ in 1..count {
        group.push(bind(addr, true)?);
    }
    #[cfg(target_os = "linux")]
    if count > 1 {
        route_by_connection_id(&group[0], count)?;
    }
    Ok(group)
}

/// Connections that may wait until a process accepts them, as in tokio.
#[cfg(unix)]
const BACKLOG: i32 = 1024;

/// Opens `count` listening TCP sockets on one port, in the order of the seats.
///
/// The process that calls this keeps them open too. So a connection that arrives
/// while a process is replaced waits for the new one.
#[cfg(unix)]
pub fn open_tcp_group(addr: SocketAddr, count: usize) -> io::Result<Vec<TcpListener>> {
    if count == 0 || count > MAX_SEATS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a group has 1 to {MAX_SEATS} processes, not {count}"),
        ));
    }
    let open = |addr: SocketAddr, shared: bool| {
        let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
        // A new start must not wait for old connections of the last one to expire.
        socket.set_reuse_address(true)?;
        socket.set_reuse_port(shared)?;
        socket
            .bind(&addr.into())
            .map_err(|e| io::Error::new(e.kind(), format!("cannot listen on TCP {addr}: {e}")))?;
        Ok::<_, io::Error>(socket)
    };
    // As above: the first one takes the port alone.
    let first = open(addr, false)?;
    first.set_reuse_port(true)?;
    let mut group: Vec<TcpListener> = Vec::with_capacity(count);
    first.listen(BACKLOG)?;
    group.push(first.into());
    let addr = group[0].local_addr()?;
    for _ in 1..count {
        let socket = open(addr, true)?;
        socket.listen(BACKLOG)?;
        group.push(socket.into());
    }
    Ok(group)
}

/// Several processes on one port need Unix.
#[cfg(not(unix))]
pub fn open_tcp_group(_addr: SocketAddr, _count: usize) -> io::Result<Vec<TcpListener>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "several processes on one TCP port need Linux",
    ))
}

/// Tells the kernel how to choose among the sockets of the group.
#[cfg(target_os = "linux")]
fn route_by_connection_id(socket: &UdpSocket, count: usize) -> io::Result<()> {
    // Classic BPF. The program sees the UDP payload and returns a seat.
    const LOAD_BYTE: u16 = (libc::BPF_LD | libc::BPF_B | libc::BPF_ABS) as u16;
    const JUMP_IF_SET: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
    const JUMP: u16 = (libc::BPF_JMP | libc::BPF_JA) as u16;
    const MODULO: u16 = (libc::BPF_ALU | libc::BPF_MOD | libc::BPF_K) as u16;
    const RETURN: u16 = (libc::BPF_RET | libc::BPF_A) as u16;
    let step = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let mut program = [
        // The highest bit tells a long header from a short one.
        step(LOAD_BYTE, 0, 0, 0),
        step(JUMP_IF_SET, 0, 2, 0x80),
        // Long: flags, version (4), length of the ID, ID. Before the server has
        // answered, the client made up the ID, so new clients spread out evenly.
        step(LOAD_BYTE, 0, 0, 6),
        step(JUMP, 0, 0, 1),
        // Short: flags, ID.
        step(LOAD_BYTE, 0, 0, 1),
        step(MODULO, 0, 0, count as u32),
        step(RETURN, 0, 0, 0),
    ];
    let program = libc::sock_fprog {
        len: program.len() as u16,
        filter: program.as_mut_ptr(),
    };
    // SAFETY: the pointer and the length describe `program`, which outlives the
    // call. The kernel copies and checks it, and keeps no pointer to it.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ATTACH_REUSEPORT_CBPF,
            (&raw const program).cast(),
            size_of_val(&program) as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Random connection IDs whose first byte leads back to this seat.
pub(crate) struct SeatIds(pub Seat);

impl ConnectionIdGenerator for SeatIds {
    fn generate_cid(&mut self) -> ConnectionId {
        let Seat { index, count } = self.0;
        let mut id = [0; ID_LEN];
        SystemRandom::new()
            .fill(&mut id)
            .expect("the kernel gives random bytes");
        // Whole rounds only, so that the number fits into the byte.
        let rounds = 256 / count;
        let round = usize::from(id[0]) % rounds;
        id[0] = (round * count + index) as u8;
        ConnectionId::new(&id)
    }

    fn validate(&self, id: &ConnectionId) -> Result<(), InvalidCid> {
        let first = id.first().ok_or(InvalidCid)?;
        if usize::from(*first) % self.0.count == self.0.index {
            Ok(())
        } else {
            Err(InvalidCid)
        }
    }

    fn cid_len(&self) -> usize {
        ID_LEN
    }

    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_lead_back_to_their_seat() {
        for count in [1, 2, 3, 7, MAX_SEATS] {
            for index in 0..count {
                let mut ids = SeatIds(Seat::new(index, count).unwrap());
                let mut first = std::collections::HashSet::new();
                for _ in 0..500 {
                    let id = ids.generate_cid();
                    assert_eq!(id.len(), ID_LEN);
                    assert_eq!(usize::from(id[0]) % count, index);
                    assert!(ids.validate(&id).is_ok());
                    first.insert(id[0]);
                }
                // The other bits stay random.
                assert!(first.len() * 2 > 256 / count);
            }
        }
        let other = SeatIds(Seat::new(1, 2).unwrap()).generate_cid();
        assert!(SeatIds(Seat::new(0, 2).unwrap()).validate(&other).is_err());
    }

    #[test]
    fn wrong_groups_are_refused() {
        assert!(Seat::new(2, 2).is_none());
        assert!(Seat::new(0, 0).is_none());
        assert!(Seat::new(0, MAX_SEATS + 1).is_none());
        let addr = "127.0.0.1:0".parse().unwrap();
        for count in [0, MAX_SEATS + 1] {
            assert!(open_group(addr, count).is_err());
            assert!(open_tcp_group(addr, count).is_err());
        }
        // Neither a second group nor a single server may join.
        #[cfg(target_os = "linux")]
        {
            let group = open_group(addr, 2).unwrap();
            let taken = group[0].local_addr().unwrap();
            assert!(open_group(taken, 2).is_err());
            assert!(bind(taken, false).is_err());
            let group = open_tcp_group(addr, 3).unwrap();
            let taken = group[0].local_addr().unwrap();
            assert!(group.iter().all(|s| s.local_addr().unwrap() == taken));
            assert!(open_tcp_group(taken, 2).is_err());
            assert!(TcpListener::bind(taken).is_err());
        }
    }
}
