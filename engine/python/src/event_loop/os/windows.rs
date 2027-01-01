//! Windows backend: `WSAPoll`, loopback `Wake`, `QueryPerformanceCounter`,
//! `GetCurrentThreadId`, `recv`/`send`, and scatter-gather `WSASend`.

use std::io;
use std::sync::{Mutex, OnceLock, PoisonError};

use pyo3::prelude::*;

use super::{Change, READ, WRITE};
use crate::bridge::wake::Wake;

const POLLRDNORM: i16 = 0x0100;
const POLLWRNORM: i16 = 0x0010;
const POLLERR: i16 = 0x0001;
const POLLHUP: i16 = 0x0002;
const POLLNVAL: i16 = 0x0004;

const SOL_SOCKET: i32 = 0xffff;
const SO_TYPE: i32 = 0x1008;
const WSAEINTR: i32 = 10004;
const WSAEBADF: i32 = 10009;
const WSAEWOULDBLOCK: i32 = 10035;
const WSAENOTSOCK: i32 = 10038;

#[repr(C)]
#[derive(Clone, Copy)]
struct WsaPollFd {
    fd: usize,
    events: i16,
    revents: i16,
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAPoll(fds: *mut WsaPollFd, nfds: u32, timeout: i32) -> i32;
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

#[derive(Clone, Copy)]
struct WatchEntry {
    fd: i32,
    generation: u32,
    interest: u32,
}

struct PollState {
    entries: Vec<WatchEntry>,
    snapshot: Vec<WatchEntry>,
    pollfds: Vec<WsaPollFd>,
}

pub(in crate::event_loop) struct Poller {
    wake: Wake,
    state: Mutex<PollState>,
}

impl Poller {
    pub(in crate::event_loop) fn new() -> io::Result<Self> {
        Ok(Self {
            wake: Wake::new()?,
            state: Mutex::new(PollState {
                entries: Vec::with_capacity(64),
                snapshot: Vec::with_capacity(64),
                pollfds: Vec::with_capacity(65),
            }),
        })
    }

    pub(in crate::event_loop) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        let sock = usize::try_from(fd).map_err(|_| io::Error::from_raw_os_error(WSAEBADF))?;
        if matches!(change, Change::Add) {
            let mut ty: i32 = 0;
            let mut len: i32 = std::mem::size_of::<i32>() as i32;
            if unsafe { getsockopt(sock, SOL_SOCKET, SO_TYPE, (&raw mut ty).cast(), &raw mut len) } != 0 {
                let err = unsafe { WSAGetLastError() };
                return Err(io::Error::from_raw_os_error(if err == 0 { WSAENOTSOCK } else { err }));
            }
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match change {
            Change::Add => state.entries.push(WatchEntry { fd, generation, interest }),
            Change::Modify => {
                if let Some(entry) = state.entries.iter_mut().find(|e| e.fd == fd) {
                    entry.generation = generation;
                    entry.interest = interest;
                } else {
                    state.entries.push(WatchEntry { fd, generation, interest });
                }
            }
            Change::Delete => {
                if let Some(pos) = state.entries.iter().position(|e| e.fd == fd) {
                    state.entries.swap_remove(pos);
                }
            }
        }
        Ok(())
    }

    pub(in crate::event_loop) fn wait(&self, events: &mut Vec<Event>, timeout: Option<f64>) -> io::Result<()> {
        debug_assert!(events.is_empty());
        let (mut snapshot, mut pollfds) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.entries.is_empty() && timeout == Some(0.0) {
                return Ok(());
            }
            let mut snapshot = std::mem::take(&mut state.snapshot);
            let mut pollfds = std::mem::take(&mut state.pollfds);
            snapshot.clear();
            snapshot.extend_from_slice(&state.entries);
            drop(state);
            pollfds.clear();
            pollfds.reserve(snapshot.len() + 1);
            pollfds.push(WsaPollFd { fd: self.wake.fd() as u32 as usize, events: POLLRDNORM, revents: 0 });
            for entry in &snapshot {
                let mut ev = 0i16;
                if entry.interest & READ != 0 {
                    ev |= POLLRDNORM;
                }
                if entry.interest & WRITE != 0 {
                    ev |= POLLWRNORM;
                }
                pollfds.push(WsaPollFd { fd: entry.fd as usize, events: ev, revents: 0 });
            }
            (snapshot, pollfds)
        };
        let ms: i32 = match timeout {
            None => -1,
            Some(0.0) => 0,
            Some(secs) => (secs * 1000.0).ceil().min(i32::MAX as f64) as i32,
        };
        let res = match u32::try_from(pollfds.len()) {
            Err(_) => Err(io::Error::from_raw_os_error(WSAEBADF)),
            Ok(nfds) => {
                let n = unsafe { WSAPoll(pollfds.as_mut_ptr(), nfds, ms) };
                if n < 0 {
                    Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
                } else if n == 0 {
                    Ok(())
                } else {
                    self.collect_events(n, &pollfds, &snapshot, events)
                }
            }
        };
        snapshot.clear();
        pollfds.clear();
        if snapshot.capacity() > 1024 {
            snapshot.shrink_to(256);
        }
        if pollfds.capacity() > 1024 {
            pollfds.shrink_to(256);
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.snapshot.capacity() < snapshot.capacity() {
            state.snapshot = snapshot;
        }
        if state.pollfds.capacity() < pollfds.capacity() {
            state.pollfds = pollfds;
        }
        res
    }

    fn collect_events(&self, n: i32, pollfds: &[WsaPollFd], snapshot: &[WatchEntry], events: &mut Vec<Event>) -> io::Result<()> {
        let mut seen = 0i32;
        let wake_rev = pollfds[0].revents;
        if wake_rev != 0 {
            seen += 1;
            if (wake_rev & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "wake socket closed"));
            }
            self.wake.clear();
        }
        if seen == n {
            return Ok(());
        }
        for (pfd, entry) in pollfds[1..].iter().zip(snapshot) {
            let rev = pfd.revents;
            if rev == 0 {
                continue;
            }
            seen += 1;
            let mut ready = 0;
            if (rev & (POLLRDNORM | POLLERR | POLLHUP | POLLNVAL)) != 0 {
                ready |= READ;
            }
            if (rev & (POLLWRNORM | POLLERR | POLLHUP | POLLNVAL)) != 0 {
                ready |= WRITE;
            }
            if ready != 0 {
                events.push(Event { fd: entry.fd, generation: entry.generation, ready });
            }
            if seen == n {
                break;
            }
        }
        Ok(())
    }

    pub(in crate::event_loop) fn wake(&self) {
        self.wake.signal();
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
