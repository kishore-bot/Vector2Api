//! macOS backend: `kqueue` with single-syscall changelist batching, zero-fd
//! `EVFILT_USER` wakeups, `CLOCK_MONOTONIC`, and `read`/`write`/`writev`.

use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, PoisonError};

use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;

use super::{Change, READ, WRITE};

const WAKE_IDENT: usize = usize::MAX;

#[repr(transparent)]
pub(in crate::event_loop) struct Event(libc::kevent);

// SAFETY: `udata` holds our own encoded fd+generation.
unsafe impl Send for Event {}

struct ChangeState {
    pending: Vec<libc::kevent>,
    /// Filters currently registered in kqueue (or queued as `EV_ADD`) per fd.
    registered: HashMap<i32, u32>,
}

// SAFETY: `udata` of each `kevent` holds our own encoded fd and generation, no pointer.
unsafe impl Send for ChangeState {}

pub(in crate::event_loop) struct Poller {
    kq: i32,
    changes: Mutex<ChangeState>,
}

fn flush_pending(kq: i32, pending: &mut Vec<libc::kevent>) {
    let mut receipts = [libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    }; 16];
    let ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    for chunk in pending.chunks_mut(receipts.len()) {
        for ev in chunk.iter_mut() {
            ev.flags |= libc::EV_RECEIPT;
        }
        while unsafe {
            libc::kevent(kq, chunk.as_ptr(), chunk.len() as i32, receipts.as_mut_ptr(), chunk.len() as i32, &ts)
        } < 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
        {}
    }
    pending.clear();
    if pending.capacity() > 256 {
        pending.shrink_to(32);
    }
}

impl Poller {
    pub(in crate::event_loop) fn new() -> io::Result<Self> {
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(kq, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(kq) };
            return Err(err);
        }
        let wake_ev = libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        if unsafe { libc::kevent(kq, &wake_ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(kq) };
            return Err(err);
        }
        Ok(Self {
            kq,
            changes: Mutex::new(ChangeState {
                pending: Vec::with_capacity(32),
                registered: HashMap::new(),
            }),
        })
    }

    fn make_ev(fd: i32, filter: i16, flags: u16, generation: u32) -> libc::kevent {
        let udata = ((fd as u32 as usize) | ((generation as usize) << 32)) as *mut libc::c_void;
        libc::kevent { ident: fd as usize, filter, flags, fflags: 0, data: 0, udata }
    }

    pub(in crate::event_loop) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        if fd < 0 {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        let mut batch = [Self::make_ev(fd, libc::EVFILT_READ, 0, generation); 2];
        let mut len = 0;
        let mut state = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        match change {
            Change::Add => {
                if interest & READ != 0 {
                    batch[len] = Self::make_ev(fd, libc::EVFILT_READ, libc::EV_ADD, generation);
                    len += 1;
                }
                if interest & WRITE != 0 {
                    batch[len] = Self::make_ev(fd, libc::EVFILT_WRITE, libc::EV_ADD, generation);
                    len += 1;
                }
                if len == 0 {
                    return Ok(());
                }
                // Flush deferred deletes before immediate add so fd reuse never deletes the new watch.
                if !state.pending.is_empty() {
                    flush_pending(self.kq, &mut state.pending);
                }
                // Apply immediately so invalid fds fail synchronously in `add_reader`.
                if unsafe { libc::kevent(self.kq, batch.as_ptr(), len as i32, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                let current = state.registered.get(&fd).copied().unwrap_or(0);
                state.registered.insert(fd, current | interest);
            }
            Change::Modify => {
                let current = state.registered.get(&fd).copied().unwrap_or(0);
                if (interest & READ) != (current & READ) {
                    let flags = if interest & READ != 0 { libc::EV_ADD } else { libc::EV_DELETE };
                    batch[len] = Self::make_ev(fd, libc::EVFILT_READ, flags, generation);
                    len += 1;
                }
                if (interest & WRITE) != (current & WRITE) {
                    let flags = if interest & WRITE != 0 { libc::EV_ADD } else { libc::EV_DELETE };
                    batch[len] = Self::make_ev(fd, libc::EVFILT_WRITE, flags, generation);
                    len += 1;
                }
                if len == 0 {
                    return Ok(());
                }
                if interest == 0 {
                    state.registered.remove(&fd);
                } else {
                    state.registered.insert(fd, interest);
                }
                state.pending.extend_from_slice(&batch[..len]);
            }
            Change::Delete => {
                let Some(current) = state.registered.remove(&fd) else {
                    return Ok(());
                };
                if current & READ != 0 {
                    batch[len] = Self::make_ev(fd, libc::EVFILT_READ, libc::EV_DELETE, generation);
                    len += 1;
                }
                if current & WRITE != 0 {
                    batch[len] = Self::make_ev(fd, libc::EVFILT_WRITE, libc::EV_DELETE, generation);
                    len += 1;
                }
                if len > 0 {
                    state.pending.extend_from_slice(&batch[..len]);
                }
                if state.registered.is_empty() && state.registered.capacity() > 256 {
                    state.registered.shrink_to(64);
                }
            }
        }
        Ok(())
    }

    pub(in crate::event_loop) fn wait(&self, events: &mut Vec<Event>, timeout: Option<f64>) -> io::Result<()> {
        debug_assert!(events.is_empty());
        let ts = timeout.map(|secs| libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: (secs.fract() * 1e9).ceil().min(999_999_999.0) as _,
        });
        let ts_ptr = ts.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        let cap = events.capacity().min(i32::MAX as usize) as i32;
        let ptr = events.as_mut_ptr().cast::<libc::kevent>();
        let mut batch = {
            let mut state = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            if state.pending.is_empty() {
                None
            } else {
                Some(std::mem::take(&mut state.pending))
            }
        };
        let n = match batch.as_deref() {
            Some(pending) => unsafe { libc::kevent(self.kq, pending.as_ptr(), pending.len() as i32, ptr, cap, ts_ptr) },
            None => unsafe { libc::kevent(self.kq, std::ptr::null(), 0, ptr, cap, ts_ptr) },
        };
        if let Some(mut buf) = batch.take() {
            buf.clear();
            if buf.capacity() > 256 {
                buf.shrink_to(32);
            }
            let mut state = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            if state.pending.is_empty() {
                state.pending = buf;
            }
        }
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { events.set_len(n as usize) };
        Ok(())
    }

    pub(in crate::event_loop) fn wake(&self) {
        let ev = libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: 0,
            fflags: libc::NOTE_TRIGGER,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        unsafe { libc::kevent(self.kq, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    }

    pub(in crate::event_loop) fn read(&self, event: &Event) -> Option<(i32, u32, u32)> {
        if event.0.filter == libc::EVFILT_USER {
            return None;
        }
        // EV_DELETE on a closed fd surfaces as EV_ERROR inside kevent output; ignore it.
        if (event.0.flags & libc::EV_ERROR) != 0 && event.0.data == libc::ENOENT as isize {
            return None;
        }
        let udata = event.0.udata as usize;
        let fd = udata as u32 as i32;
        let generation = (udata >> 32) as u32;
        let mut ready = 0;
        if event.0.filter == libc::EVFILT_READ {
            ready |= READ;
        } else if event.0.filter == libc::EVFILT_WRITE {
            ready |= WRITE;
        }
        if (event.0.flags & (libc::EV_EOF | libc::EV_ERROR)) != 0 {
            ready |= READ | WRITE;
        }
        Some((fd, generation, ready))
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        unsafe { libc::close(self.kq) };
    }
}

pub(in crate::event_loop) fn monotonic_now() -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

pub(in crate::event_loop) fn thread_id() -> usize {
    unsafe { libc::pthread_self() as usize }
}

pub(in crate::event_loop) fn sock_read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 { Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn sock_read_buf(fd: i32, buf: &mut Vec<u8>) -> Result<usize, i32> {
    buf.clear();
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.capacity()) };
    if n < 0 {
        Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO))
    } else {
        let len = n as usize;
        // SAFETY: `read` initialized `len` bytes into `buf`'s capacity.
        unsafe { buf.set_len(len) };
        Ok(len)
    }
}

pub(in crate::event_loop) fn sock_write(fd: i32, buf: &[u8]) -> Result<usize, i32> {
    let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
    if n < 0 { Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)) } else { Ok(n as usize) }
}

pub(in crate::event_loop) fn retry_errno(code: i32) -> bool {
    code == libc::EAGAIN || code == libc::EINTR
}

pub(in crate::event_loop) fn strerror(py: Python<'_>, code: i32) -> Py<PyAny> {
    let said = py.import("os").and_then(|os| os.call_method1("strerror", (code,))?.extract::<String>());
    PyOSError::new_err((code, said.unwrap_or_default())).into_value(py).into_any()
}
