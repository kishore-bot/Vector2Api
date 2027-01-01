//! Windows backend: `WSAPoll`, loopback `Wake`, `QueryPerformanceCounter`,
//! `GetCurrentThreadId`, `recv`/`send`, and scatter-gather `WSASend`.

use std::io;
use std::sync::{Mutex, OnceLock};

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

pub(in crate::event_loop) struct Poller {
    wake: Wake,
    entries: Mutex<Vec<WatchEntry>>,
}

impl Poller {
    pub(in crate::event_loop) fn new() -> io::Result<Self> {
        Ok(Self { wake: Wake::new()?, entries: Mutex::new(Vec::with_capacity(64)) })
    }

    pub(in crate::event_loop) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        if fd < 0 {
            return Err(io::Error::from_raw_os_error(WSAEBADF));
        }
        if matches!(change, Change::Add) {
            let mut ty: i32 = 0;
            let mut len: i32 = std::mem::size_of::<i32>() as i32;
            if unsafe { getsockopt(fd as u32 as usize, SOL_SOCKET, SO_TYPE, (&raw mut ty).cast(), &raw mut len) } != 0 {
                let err = unsafe { WSAGetLastError() };
                return Err(io::Error::from_raw_os_error(if err == 0 { WSAENOTSOCK } else { err }));
            }
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match change {
            Change::Add => entries.push(WatchEntry { fd, generation, interest }),
            Change::Modify => {
                if let Some(entry) = entries.iter_mut().find(|e| e.fd == fd) {
                    entry.generation = generation;
                    entry.interest = interest;
                } else {
                    entries.push(WatchEntry { fd, generation, interest });
                }
            }
            Change::Delete => entries.retain(|e| e.fd != fd),
        }
        Ok(())
    }

    pub(in crate::event_loop) fn wait(&self, events: &mut Vec<Event>, timeout: Option<f64>) -> io::Result<()> {
        events.clear();
        let snapshot = self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut pollfds = Vec::with_capacity(snapshot.len() + 1);
        pollfds.push(WsaPollFd { fd: self.wake.fd() as u32 as usize, events: POLLRDNORM, revents: 0 });
        for entry in &snapshot {
            let mut ev = 0i16;
            if entry.interest & READ != 0 {
                ev |= POLLRDNORM;
            }
            if entry.interest & WRITE != 0 {
                ev |= POLLWRNORM;
            }
            pollfds.push(WsaPollFd { fd: entry.fd as u32 as usize, events: ev, revents: 0 });
        }
        let ms: i32 = match timeout {
            None => -1,
            Some(0.0) => 0,
            Some(secs) => (secs * 1000.0).ceil().min(i32::MAX as f64) as i32,
        };
        let n = unsafe { WSAPoll(pollfds.as_mut_ptr(), pollfds.len() as u32, ms) };
        if n < 0 {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        if n == 0 {
            return Ok(());
        }
        if pollfds[0].revents != 0 {
            self.wake.clear();
        }
        for (pfd, entry) in pollfds[1..].iter().zip(&snapshot) {
            let rev = pfd.revents;
            if rev == 0 {
                continue;
            }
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
    let n = unsafe { recv(fd as u32 as usize, buf.as_mut_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
    if n < 0 { Err(unsafe { WSAGetLastError() }) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn sock_read_buf(fd: i32, buf: &mut Vec<u8>) -> Result<usize, i32> {
    buf.clear();
    let cap = buf.capacity().min(i32::MAX as usize) as i32;
    let n = unsafe { recv(fd as u32 as usize, buf.as_mut_ptr(), cap, 0) };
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
    let n = unsafe { send(fd as u32 as usize, buf.as_ptr(), buf.len().min(i32::MAX as usize) as i32, 0) };
    if n < 0 { Err(unsafe { WSAGetLastError() }) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn retry_errno(code: i32) -> bool {
    code == WSAEWOULDBLOCK || code == WSAEINTR
}

pub(in crate::event_loop) fn strerror(py: Python<'_>, code: i32) -> Py<PyAny> {
    PyErr::from(io::Error::from_raw_os_error(code)).into_value(py).into_any()
}
