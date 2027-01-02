//! Platform-specific kernel multiplexer, wakeup, clock, thread id, and socket I/O.

pub(in crate::event_loop) const READ: u32 = 1;
pub(in crate::event_loop) const WRITE: u32 = 2;

pub(in crate::event_loop) enum Change {
    Add,
    Modify,
    Delete,
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(in crate::event_loop) use linux::{Event, Poller, monotonic_now, retry_errno, sock_read, sock_read_buf, sock_write, strerror, thread_id};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(in crate::event_loop) use macos::{Event, Poller, monotonic_now, retry_errno, sock_read, sock_read_buf, sock_write, strerror, thread_id};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(in crate::event_loop) use windows::{Event, Poller, monotonic_now, retry_errno, sock_read, sock_read_buf, sock_write, strerror, thread_id};
