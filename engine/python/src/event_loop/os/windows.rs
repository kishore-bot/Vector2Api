//! Windows backend: readiness from AFD through a completion port (`polling`), `QueryPerformanceCounter`,
//! `GetCurrentThreadId`, `recv`/`send`, and scatter-gather `WSASend`.

use std::io;
use std::os::windows::io::{BorrowedSocket, RawSocket};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use polling::PollMode;
use pyo3::prelude::*;

use super::{Change, READ, WRITE};

const SOL_SOCKET: i32 = 0xffff;
const SO_TYPE: i32 = 0x1008;
const WSAEINTR: i32 = 10004;
const WSAEBADF: i32 = 10009;
const WSAEWOULDBLOCK: i32 = 10035;
const WSAENOTSOCK: i32 = 10038;

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn recv(s: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
    fn send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;
    fn getsockopt(s: usize, level: i32, optname: i32, optval: *mut u8, optlen: *mut i32) -> i32;
    fn WSAGetLastError() -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(count: *mut i64) -> i32;
    fn QueryPerformanceFrequency(freq: *mut i64) -> i32;
    fn GetCurrentThreadId() -> u32;
}

pub(in crate::event_loop) struct Event {
    fd: i32,
    generation: u32,
    ready: u32,
}

const _: () = assert!(usize::BITS == 64, "the key of a socket holds its number and its generation");

fn key(fd: i32, generation: u32) -> usize {
    (u64::from(fd as u32) | (u64::from(generation) << 32)) as usize
}

fn wanted(fd: i32, generation: u32, interest: u32) -> polling::Event {
    polling::Event::new(key(fd, generation), interest & READ != 0, interest & WRITE != 0)
}

/// Windows is told once of each socket and then names those that are ready (AFD and
/// a completion port). `WSAPoll` and `select` look at all of them on every turn.
pub(in crate::event_loop) struct Poller {
    poller: polling::Poller,
    /// Only the thread of the loop waits; the lock is never contended.
    found: Mutex<polling::Events>,
}

impl Poller {
    pub(in crate::event_loop) fn new() -> io::Result<Self> {
        Ok(Self { poller: polling::Poller::new()?, found: Mutex::new(polling::Events::new()) })
    }

    pub(in crate::event_loop) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        let sock = usize::try_from(fd).map_err(|_| io::Error::from_raw_os_error(WSAEBADF))?;
        // SAFETY: only the number is used, and Windows checks it. It is not closed here.
        let source = unsafe { BorrowedSocket::borrow_raw(sock as RawSocket) };
        let event = wanted(fd, generation, interest);
        match change {
            Change::Add => {
                let mut ty: i32 = 0;
                let mut len: i32 = std::mem::size_of::<i32>() as i32;
                if unsafe { getsockopt(sock, SOL_SOCKET, SO_TYPE, (&raw mut ty).cast(), &raw mut len) } != 0 {
                    let err = unsafe { WSAGetLastError() };
                    return Err(io::Error::from_raw_os_error(if err == 0 { WSAENOTSOCK } else { err }));
                }
                // SAFETY: a socket that is closed without `Delete` is forgotten by the
                // poller itself (AFD reports the close).
                match unsafe { self.poller.add_with_mode(&source, event, PollMode::Level) } {
                    // Closed without `Delete`, and a new socket has its number.
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let _ = self.poller.delete(source);
                        unsafe { self.poller.add_with_mode(&source, event, PollMode::Level) }
                    }
                    other => other,
                }
            }
            Change::Modify => self.poller.modify_with_mode(source, event, PollMode::Level),
            Change::Delete => self.poller.delete(source),
        }
    }

    pub(in crate::event_loop) fn wait(&self, events: &mut Vec<Event>, timeout: Option<f64>) -> io::Result<()> {
        debug_assert!(events.is_empty());
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        found.clear();
        self.poller.wait(&mut found, timeout.map(|secs| Duration::from_secs_f64(secs.max(0.0))))?;
        events.extend(found.iter().map(|event| Event {
            fd: event.key as u32 as i32,
            generation: (event.key as u64 >> 32) as u32,
            ready: if event.readable { READ } else { 0 } | if event.writable { WRITE } else { 0 },
        }));
        Ok(())
    }

    pub(in crate::event_loop) fn wake(&self) {
        // It fails only when the port is gone, and then nobody waits.
        let _ = self.poller.notify();
    }

    pub(in crate::event_loop) fn read(&self, event: &Event) -> Option<(i32, u32, u32)> {
        Some((event.fd, event.generation, event.ready))
    }
}

pub(in crate::event_loop) fn monotonic_now() -> f64 {
    static FREQ: OnceLock<f64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 1i64;
        unsafe { QueryPerformanceFrequency(&raw mut f) };
        f.max(1) as f64
    });
    let mut count = 0i64;
    unsafe { QueryPerformanceCounter(&raw mut count) };
    count as f64 / freq
}

pub(in crate::event_loop) fn thread_id() -> usize {
    unsafe { GetCurrentThreadId() as usize }
}

pub(in crate::event_loop) fn sock_read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    let sock = usize::try_from(fd).map_err(|_| WSAEBADF)?;
    let n = unsafe { recv(sock, buf.as_mut_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
    if n < 0 { Err(unsafe { WSAGetLastError() }) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn sock_read_buf(fd: i32, buf: &mut Vec<u8>) -> Result<usize, i32> {
    let sock = usize::try_from(fd).map_err(|_| WSAEBADF)?;
    buf.clear();
    let cap = buf.capacity().min(i32::MAX as usize) as i32;
    let n = unsafe { recv(sock, buf.as_mut_ptr(), cap, 0) };
    if n < 0 {
        Err(unsafe { WSAGetLastError() })
    } else {
        let len = n as usize;
        // SAFETY: `recv` initialized `len` bytes into `buf`'s capacity.
        unsafe { buf.set_len(len) };
        Ok(len)
    }
}

pub(in crate::event_loop) fn sock_write(fd: i32, buf: &[u8]) -> Result<usize, i32> {
    let sock = usize::try_from(fd).map_err(|_| WSAEBADF)?;
    let n = unsafe { send(sock, buf.as_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
    if n < 0 { Err(unsafe { WSAGetLastError() }) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn retry_errno(code: i32) -> bool {
    code == WSAEWOULDBLOCK || code == WSAEINTR
}

pub(in crate::event_loop) fn strerror(py: Python<'_>, code: i32) -> Py<PyAny> {
    PyErr::from(io::Error::from_raw_os_error(code)).into_value(py).into_any()
}
