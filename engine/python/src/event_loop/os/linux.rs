//! Linux backend: direct `epoll_wait` / `epoll_pwait2`, `eventfd`, vDSO clock,
//! `pthread_self`, and `write`/`writev`.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};

use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use rustix::buffer::spare_capacity;
use rustix::event::{Timespec, epoll};
use rustix::io::Errno;

use super::{Change, READ, WRITE};
use crate::bridge::wake::Wake;

const WOKEN: u64 = u64::MAX;

#[repr(transparent)]
pub(in crate::event_loop) struct Event(epoll::Event);

// SAFETY: `epoll::Event` user data stores only our encoded fd+generation.
unsafe impl Send for Event {}

#[cfg_attr(target_arch = "x86_64", repr(C, packed))]
#[cfg_attr(not(target_arch = "x86_64"), repr(C))]
#[derive(Clone, Copy)]
struct RawEpollEvent {
    _events: u32,
    _data: u64,
}

const _: () = assert!(std::mem::size_of::<RawEpollEvent>() == std::mem::size_of::<epoll::Event>());
const _: () = assert!(std::mem::align_of::<RawEpollEvent>() <= std::mem::align_of::<Event>());

unsafe extern "C" {
    fn epoll_wait(epfd: i32, events: *mut RawEpollEvent, maxevents: i32, timeout: i32) -> i32;
    fn pthread_self() -> usize;
}

pub(in crate::event_loop) struct Poller {
    epoll: OwnedFd,
    wake: Wake,
}

impl Poller {
    pub(in crate::event_loop) fn new() -> io::Result<Self> {
        let poller = Self { epoll: epoll::create(epoll::CreateFlags::CLOEXEC)?, wake: Wake::new()? };
        let data = epoll::EventData::new_u64(WOKEN);
        // SAFETY: `wake` fd stays open as long as `Poller`.
        let wake = unsafe { BorrowedFd::borrow_raw(poller.wake.fd()) };
        epoll::add(&poller.epoll, wake, data, epoll::EventFlags::IN)?;
        Ok(poller)
    }

    pub(in crate::event_loop) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        if fd < 0 {
            return Err(Errno::BADF.into());
        }
        // SAFETY: kernel validates the fd.
        let fd_ref = unsafe { BorrowedFd::borrow_raw(fd) };
        let data = epoll::EventData::new_u64(u64::from(fd as u32) | (u64::from(generation) << 32));
        let mut flags = epoll::EventFlags::empty();
        if interest & READ != 0 {
            flags |= epoll::EventFlags::IN;
        }
        if interest & WRITE != 0 {
            flags |= epoll::EventFlags::OUT;
        }
        match change {
            Change::Add => epoll::add(&self.epoll, fd_ref, data, flags)?,
            Change::Modify => epoll::modify(&self.epoll, fd_ref, data, flags)?,
            Change::Delete => epoll::delete(&self.epoll, fd_ref)?,
        }
        Ok(())
    }

    #[inline]
    pub(in crate::event_loop) fn wait(&self, events: &mut Vec<Event>, timeout: Option<f64>) -> io::Result<()> {
        debug_assert!(events.is_empty());
        let ms: Option<i32> = match timeout {
            None => Some(-1),
            Some(0.0) => Some(0),
            Some(secs) if secs >= 0.05 => Some((secs * 1000.0).ceil().min(i32::MAX as f64) as i32),
            Some(_) => None,
        };
        if let Some(ms) = ms {
            let cap = events.capacity().min(i32::MAX as usize);
            let ptr = events.as_mut_ptr().cast::<RawEpollEvent>();
            let n = unsafe { epoll_wait(self.epoll.as_raw_fd(), ptr, cap as i32, ms) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: kernel initialized `n` elements of `Event` (transparent over `epoll::Event`).
            unsafe { events.set_len(n as usize) };
            return Ok(());
        }
        let secs = timeout.unwrap_or(0.0);
        let ts = Timespec {
            tv_sec: secs as i64,
            tv_nsec: (secs.fract() * 1e9).ceil().min(999_999_999.0) as _,
        };
        // SAFETY: `Event` is `#[repr(transparent)]` over `epoll::Event`.
        let raw_events = unsafe { &mut *(std::ptr::from_mut(events).cast::<Vec<epoll::Event>>()) };
        epoll::wait(&self.epoll, spare_capacity(raw_events), Some(&ts))?;
        Ok(())
    }

    #[inline]
    pub(in crate::event_loop) fn wake(&self) {
        self.wake.signal();
    }

    #[inline]
    pub(in crate::event_loop) fn read(&self, event: &Event) -> Option<(i32, u32, u32)> {
        let data = event.0.data.u64();
        if data == WOKEN {
            self.wake.clear();
            return None;
        }
        let flags = event.0.flags;
        let mut ready = 0;
        if !flags.difference(epoll::EventFlags::OUT).is_empty() {
            ready |= READ;
        }
        if !flags.difference(epoll::EventFlags::IN).is_empty() {
            ready |= WRITE;
        }
        Some((data as u32 as i32, (data >> 32) as u32, ready))
    }
}

#[inline]
pub(in crate::event_loop) fn monotonic_now() -> f64 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    time.tv_sec as f64 + time.tv_nsec as f64 * 1e-9
}

#[inline]
pub(in crate::event_loop) fn thread_id() -> usize {
    // SAFETY: `pthread_self` has no preconditions and avoids TLS resolver calls.
    unsafe { pthread_self() }
}

#[inline]
pub(in crate::event_loop) fn sock_read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    rustix::io::read(unsafe { BorrowedFd::borrow_raw(fd) }, buf).map_err(Errno::raw_os_error)
}

#[inline]
pub(in crate::event_loop) fn sock_read_buf(fd: i32, buf: &mut Vec<u8>) -> Result<usize, i32> {
    buf.clear();
    let cap = buf.spare_capacity_mut();
    // SAFETY: `fd` is open and `cap` points to initialized/uninitialized capacity of `buf`.
    let n = rustix::io::read(unsafe { BorrowedFd::borrow_raw(fd) }, cap)
        .map_err(Errno::raw_os_error)?
        .0
        .len();
    // SAFETY: `rustix::io::read` initialized the first `n` bytes of `spare_capacity_mut()`.
    unsafe { buf.set_len(n) };
    Ok(n)
}

#[inline]
pub(in crate::event_loop) fn sock_write(fd: i32, buf: &[u8]) -> Result<usize, i32> {
    rustix::io::write(unsafe { BorrowedFd::borrow_raw(fd) }, buf).map_err(Errno::raw_os_error)
}

#[inline]
pub(in crate::event_loop) fn retry_errno(code: i32) -> bool {
    code == Errno::AGAIN.raw_os_error() || code == Errno::INTR.raw_os_error()
}

pub(in crate::event_loop) fn strerror(py: Python<'_>, code: i32) -> Py<PyAny> {
    let said = py.import("os").and_then(|os| os.call_method1("strerror", (code,))?.extract::<String>());
    PyOSError::new_err((code, said.unwrap_or_default())).into_value(py).into_any()
}
