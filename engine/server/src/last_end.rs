//! The end of a process whose stop does not come to an end. A handler that never returns
//! holds the event loop, and the loop is what hears a stop: without this, neither the
//! first nor the second SIGTERM would end the process.

use std::io::{self, Read, Write, pipe};
use std::os::fd::AsRawFd;
use std::time::Duration;

use libc::{SIGINT, SIGTERM};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::Timespec;

/// What a clean stop may take after `[limits] drain`: handlers that are cancelled, stop
/// hooks and modules have a few seconds each.
pub const CLEAN: Duration = Duration::from_secs(20);
/// What is left after a second stop.
pub const SECOND: Duration = Duration::from_secs(5);

/// From now on a stop of this process ends within `drain` and [`CLEAN`], and a second one
/// within [`SECOND`]. Call it after the handlers of the event loop are set: those still
/// run first. A process that ends well before never notices.
///
/// # Errors
/// The system gives no pipe, no thread or no handler.
pub fn watch(drain: Duration) -> io::Result<()> {
    let (mut told, tell) = pipe()?;
    for signal in [SIGTERM, SIGINT] {
        let tell = tell.try_clone()?;
        // SAFETY: a handler may only do what is safe in one. `write` is.
        unsafe {
            signal_hook_registry::register(signal, move || {
                let _ = (&tell).write(&[0]);
            })?;
        }
    }
    std::thread::Builder::new().name("vector2-end".into()).spawn(move || {
        let mut byte = [0];
        if told.read_exact(&mut byte).is_err() {
            return;
        }
        let mut limit = drain + CLEAN;
        if within(&told, limit) {
            limit = SECOND;
            std::thread::sleep(limit);
        }
        eprintln!(
            "error: the stop did not end within {} s, so the process is ended now. A handler does not \
             return: look for a loop without an end, or a call that waits for ever.",
            limit.as_secs()
        );
        // No clean-up: whoever holds the event loop would hold that too.
        unsafe { libc::_exit(1) };
    })?;
    Ok(())
}

/// Whether a second stop came in time.
fn within(told: &impl AsRawFd, limit: Duration) -> bool {
    // SAFETY: the pipe lives as long as its thread.
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(told.as_raw_fd()) };
    let limit = Timespec::try_from(limit).ok();
    poll(&mut [PollFd::new(&fd, PollFlags::IN)], limit.as_ref()).is_ok_and(|ready| ready > 0)
}
