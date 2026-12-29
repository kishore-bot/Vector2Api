//! A process that a template forked. It is no child of `vector2 dev`, so it is
//! held by a pidfd: that means this process and never a later one with the same
//! number. The template is its parent and reaps it when it is told to.

use std::sync::{Arc, Mutex, PoisonError};

pub use system::Forked;

#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
/// The processes of one template that nobody needs any more.
pub type Reaps = Arc<Mutex<Vec<u32>>>;

#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
fn reap(reaps: &Reaps, pid: u32) {
    reaps.lock().unwrap_or_else(PoisonError::into_inner).push(pid);
}

/// Takes the list, to tell it to the template.
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
pub fn taken(reaps: &Reaps) -> Vec<u32> {
    std::mem::take(&mut *reaps.lock().unwrap_or_else(PoisonError::into_inner))
}

#[cfg(target_os = "linux")]
mod system {
    use std::io;
    use std::os::fd::OwnedFd;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    use super::{Reaps, reap};

    /// Killed when dropped, unless it was released.
    pub struct Forked {
        pid: u32,
        handle: AsyncFd<OwnedFd>,
        reaps: Reaps,
        kill_on_drop: bool,
    }

    impl Forked {
        /// Call while the process cannot have ended and been reaped, and inside
        /// the runtime.
        pub fn hold(pid: u32, reaps: Reaps) -> io::Result<Self> {
            let number = i32::try_from(pid).ok().and_then(Pid::from_raw);
            let number = number.ok_or_else(|| io::Error::other("not a process number"))?;
            let pidfd = pidfd_open(number, PidfdFlags::empty())?;
            // SAFETY: an `OwnedFd` gives the same open descriptor until it is
            // dropped, and the `AsyncFd` owns it.
            let handle = unsafe { AsyncFd::register_with_interest(pidfd, Interest::READABLE) }
                .map_err(|error| io::Error::other(format!("{error:?}")))?;
            Ok(Self {
                pid,
                handle,
                reaps,
                kill_on_drop: true,
            })
        }

        pub fn is_running(&self) -> bool {
            let mut fds = [PollFd::new(self.handle.get_ref(), PollFlags::IN)];
            let now = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            !matches!(poll(&mut fds, Some(&now)), Ok(1..))
        }

        /// Ends when the process has ended.
        pub async fn exited(&self) {
            // The handle stays readable, so the guard is not cleared.
            let _ = self.handle.readable().await;
        }

        pub fn kill(&self) {
            let _ = pidfd_send_signal(self.handle.get_ref(), Signal::KILL);
        }

        /// Lets the process go on by itself and gives its number.
        pub fn release(mut self) -> u32 {
            self.kill_on_drop = false;
            self.pid
        }
    }

    impl Drop for Forked {
        fn drop(&mut self) {
            if !self.kill_on_drop {
                return;
            }
            if self.is_running() {
                self.kill();
            }
            reap(&self.reaps, self.pid);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    /// Nothing is forked here, so there is never one.
    pub enum Forked {}

    impl Forked {
        pub fn is_running(&self) -> bool {
            match *self {}
        }

        pub async fn exited(&self) {
            match *self {}
        }

        pub fn kill(&self) {
            match *self {}
        }
    }
}
