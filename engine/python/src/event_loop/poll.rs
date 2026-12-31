//! epoll, and the eventfd with which another thread wakes it.

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use rustix::buffer::spare_capacity;
use rustix::event::{Timespec, epoll};

use crate::bridge::wake::Wake;

pub(super) const READ: u32 = 1;
pub(super) const WRITE: u32 = 2;

/// The token of the eventfd. No fd and generation give this number.
const WOKEN: u64 = u64::MAX;

pub(super) struct Poller {
    epoll: OwnedFd,
    wake: Wake,
}

/// What `epoll_ctl` is asked to do.
pub(super) enum Change {
    Add,
    Modify,
    Delete,
}

impl Poller {
    pub(super) fn new() -> io::Result<Self> {
        let poller = Self { epoll: epoll::create(epoll::CreateFlags::CLOEXEC)?, wake: Wake::new()? };
        let data = epoll::EventData::new_u64(WOKEN);
        // SAFETY: the eventfd is open for as long as the poller.
        let wake = unsafe { BorrowedFd::borrow_raw(poller.wake.fd()) };
        epoll::add(&poller.epoll, wake, data, epoll::EventFlags::IN)?;
        Ok(poller)
    }

    pub(super) fn change(&self, change: Change, fd: i32, generation: u32, interest: u32) -> io::Result<()> {
        if fd < 0 {
            return Err(rustix::io::Errno::BADF.into());
        }
        // SAFETY: the kernel checks the number; rustix only refuses -1.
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

    /// Waits at most `timeout` seconds, or with None until something happens.
    pub(super) fn wait(&self, events: &mut Vec<epoll::Event>, timeout: Option<f64>) -> io::Result<()> {
        events.clear();
        let timeout = timeout.map(|seconds| Timespec {
            tv_sec: seconds as i64,
            // Rounded up: a wait that ends early only spins.
            tv_nsec: (seconds.fract() * 1e9).ceil().min(999_999_999.0) as _,
        });
        epoll::wait(&self.epoll, spare_capacity(events), timeout.as_ref())?;
        Ok(())
    }

    pub(super) fn wake(&self) {
        self.wake.signal();
    }

    /// The fd, its generation and what happened, or None for a wake-up.
    pub(super) fn read(&self, event: &epoll::Event) -> Option<(i32, u32, u32)> {
        let data = event.data.u64();
        if data == WOKEN {
            self.wake.clear();
            return None;
        }
        // As the selectors of Python: an error or a hang-up is both.
        let flags = event.flags;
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
