//! A file descriptor that becomes readable when another thread signals it.
//!
//! The asyncio loop watches the descriptor. On Linux it is an eventfd, as
//! before. Elsewhere it is one end of a loopback TCP pair, because Windows has
//! no eventfd and its selector loop can watch sockets.

/// The number that Python passes to `add_reader`.
pub(crate) type Fd = i32;

#[cfg(target_os = "linux")]
mod imp {
    use std::os::fd::{AsRawFd, OwnedFd};

    use rustix::event::{EventfdFlags, eventfd};

    use super::Fd;

    pub(crate) struct Wake(OwnedFd);

    #[cfg(test)]
    impl std::os::fd::AsFd for Wake {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    impl Wake {
        pub(crate) fn new() -> std::io::Result<Self> {
            Ok(Self(
                eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
                    .map_err(std::io::Error::from)?,
            ))
        }

        /// Fails only when the counter is full, and then a signal is pending.
        pub(crate) fn signal(&self) {
            let _ = rustix::io::write(&self.0, &1u64.to_ne_bytes());
        }

        /// Resets the counter.
        pub(crate) fn clear(&self) {
            let _ = rustix::io::read(&self.0, &mut [0; 8]);
        }

        pub(crate) fn fd(&self) -> Fd {
            self.0.as_raw_fd()
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    #[cfg(windows)]
    use std::os::windows::io::AsRawSocket;

    use super::Fd;

    pub(crate) struct Wake {
        writer: TcpStream,
        reader: TcpStream,
    }

    impl Wake {
        pub(crate) fn new() -> std::io::Result<Self> {
            let listener = TcpListener::bind(("127.0.0.1", 0))?;
            let writer = TcpStream::connect(listener.local_addr()?)?;
            let (reader, _) = listener.accept()?;
            writer.set_nonblocking(true)?;
            reader.set_nonblocking(true)?;
            writer.set_nodelay(true)?;
            Ok(Self { writer, reader })
        }

        /// A full buffer means a signal is already pending, so errors are ignored.
        pub(crate) fn signal(&self) {
            let _ = (&self.writer).write(&[1]);
        }

        /// Reads every pending signal.
        pub(crate) fn clear(&self) {
            let mut buffer = [0; 64];
            while let Ok(n) = (&self.reader).read(&mut buffer) {
                if n == 0 {
                    break;
                }
            }
        }

        #[cfg(windows)]
        pub(crate) fn fd(&self) -> Fd {
            // A SOCKET value fits in 32 bits on Windows (the documented range).
            self.reader.as_raw_socket() as Fd
        }

        #[cfg(not(windows))]
        pub(crate) fn fd(&self) -> Fd {
            use std::os::fd::AsRawFd;
            self.reader.as_raw_fd()
        }
    }
}

pub(crate) use imp::Wake;

/// Takes over a socket that the supervisor passed as a number.
///
/// # Safety
/// `fd` must be an open UDP socket that nothing else will close.
#[cfg(unix)]
pub(crate) unsafe fn udp_from_raw(fd: Fd) -> std::net::UdpSocket {
    use std::os::fd::FromRawFd;
    // SAFETY: the caller guarantees that `fd` is an open socket it owns.
    unsafe { std::net::UdpSocket::from_raw_fd(fd) }
}

/// Takes over a socket that the supervisor passed as a number.
///
/// # Safety
/// `fd` must be an open UDP socket that nothing else will close.
#[cfg(windows)]
pub(crate) unsafe fn udp_from_raw(fd: Fd) -> std::net::UdpSocket {
    use std::os::windows::io::FromRawSocket;
    // SAFETY: the caller guarantees that `fd` is an open socket it owns.
    unsafe { std::net::UdpSocket::from_raw_socket(fd as u64) }
}

/// Gives up a socket as a number. The caller must close it later.
#[cfg(unix)]
pub(crate) fn udp_into_raw(socket: std::net::UdpSocket) -> Fd {
    use std::os::fd::IntoRawFd;
    socket.into_raw_fd()
}

/// Gives up a socket as a number. The caller must close it later.
#[cfg(windows)]
pub(crate) fn udp_into_raw(socket: std::net::UdpSocket) -> Fd {
    use std::os::windows::io::IntoRawSocket;
    socket.into_raw_socket() as Fd
}

/// Takes over a listening TCP socket that the supervisor passed as a number.
///
/// # Safety
/// `fd` must be an open TCP listener that nothing else will close.
#[cfg(unix)]
pub(crate) unsafe fn tcp_from_raw(fd: Fd) -> std::net::TcpListener {
    use std::os::fd::FromRawFd;
    // SAFETY: the caller guarantees that `fd` is an open listener it owns.
    unsafe { std::net::TcpListener::from_raw_fd(fd) }
}

/// Gives up a listening TCP socket as a number. The caller must close it later.
#[cfg(unix)]
pub(crate) fn tcp_into_raw(socket: std::net::TcpListener) -> Fd {
    use std::os::fd::IntoRawFd;
    socket.into_raw_fd()
}

/// Takes over a listening TCP socket that the supervisor passed as a number.
///
/// # Safety
/// `fd` must be an open TCP listener that nothing else will close.
#[cfg(windows)]
pub(crate) unsafe fn tcp_from_raw(fd: Fd) -> std::net::TcpListener {
    use std::os::windows::io::FromRawSocket;
    // SAFETY: the caller guarantees that `fd` is an open listener it owns.
    unsafe { std::net::TcpListener::from_raw_socket(fd as u64) }
}

/// Gives up a listening TCP socket as a number. The caller must close it later.
#[cfg(windows)]
pub(crate) fn tcp_into_raw(socket: std::net::TcpListener) -> Fd {
    use std::os::windows::io::IntoRawSocket;
    socket.into_raw_socket() as Fd
}
