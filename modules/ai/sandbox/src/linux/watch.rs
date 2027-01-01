//! Starts the isolated process and watches it: its output, its time and the
//! caller. The process is PID 1 of its namespace, so to kill it ends all in it.

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use v2_sdk::Error;

use super::plan::Plan;
use super::{child, failed, refused};
use crate::outcome::{Limits, Outcome};

/// Time to set the isolation up and start python, on top of the time of the code.
const SETUP: Duration = Duration::from_secs(10);

/// Moves a descriptor above 2, so that setting the streams cannot overwrite it.
pub(super) fn high(fd: i32) -> Result<OwnedFd, Error> {
    // SAFETY: `fd` was just opened and is closed here; the new one is owned.
    unsafe {
        let moved = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10);
        libc::close(fd);
        if moved < 0 {
            return Err(failed("a descriptor"));
        }
        Ok(OwnedFd::from_raw_fd(moved))
    }
}

fn pipe() -> Result<(File, OwnedFd), Error> {
    let mut ends = [0; 2];
    // SAFETY: the array has room for the two descriptors.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(failed("a pipe"));
    }
    let read = high(ends[0]);
    let write = high(ends[1])?;
    Ok((File::from(read?), write))
}

/// The line on which the process asks whether its server still lives: the end of the
/// server, and the one of the process.
fn line() -> Result<(OwnedFd, OwnedFd), Error> {
    let mut ends = [0; 2];
    // SAFETY: the array holds two descriptors, which are ours after the call.
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, ends.as_mut_ptr()) } != 0 {
        return Err(failed("a line"));
    }
    let (own, other) = (high(ends[0]), high(ends[1]));
    Ok((own?, other?))
}

/// The process of one run. Dropped: killed and reaped, whatever happened.
struct Process {
    pid: libc::pid_t,
    handle: OwnedFd,
    code: Option<i64>,
}

impl Process {
    /// Clones into new namespaces; the child runs `child::start` and never comes back.
    fn start(plan: &Plan, out: &OwnedFd, err: &OwnedFd, status: &OwnedFd, life: &OwnedFd) -> Result<Self, Error> {
        let flags = libc::CLONE_NEWUSER
            | libc::CLONE_NEWNS
            | libc::CLONE_NEWNET
            | libc::CLONE_NEWPID
            | libc::CLONE_NEWIPC
            | libc::CLONE_NEWUTS
            | libc::CLONE_PIDFD;
        let mut handle: libc::c_int = -1;
        // SAFETY: the structure is zeroed and then filled; its size is given. No
        // signal of the server may run in the child, so all are held back
        // around the clone. The child only calls `child::start`.
        let pid = unsafe {
            let mut args: libc::clone_args = std::mem::zeroed();
            args.flags = flags as u64;
            args.pidfd = (&raw mut handle) as u64;
            args.exit_signal = libc::SIGCHLD as u64;
            let mut all: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&raw mut all);
            libc::pthread_sigmask(libc::SIG_SETMASK, &raw const all, &raw mut before);
            let pid = libc::syscall(libc::SYS_clone3, &raw mut args, size_of::<libc::clone_args>());
            if pid == 0 {
                let streams = [plan.code.as_raw_fd(), out.as_raw_fd(), err.as_raw_fd()];
                child::start(plan, streams, status.as_raw_fd(), life.as_raw_fd());
            }
            let error = std::io::Error::last_os_error();
            libc::pthread_sigmask(libc::SIG_SETMASK, &raw const before, std::ptr::null_mut());
            if pid < 0 {
                return Err(refused(format!("new namespaces were refused ({error})")));
            }
            pid as libc::pid_t
        };
        // SAFETY: clone3 with CLONE_PIDFD made this descriptor for us.
        let handle = unsafe { OwnedFd::from_raw_fd(handle) };
        Ok(Self { pid, handle, code: None })
    }

    fn kill(&self) {
        // SAFETY: the descriptor names this process and no other.
        unsafe {
            libc::syscall(libc::SYS_pidfd_send_signal, self.handle.as_raw_fd(), libc::SIGKILL, 0usize, 0u32);
        }
    }

    /// The exit code, or minus the signal; `None` while it runs.
    fn ended(&mut self) -> Option<i64> {
        if self.code.is_none() {
            let mut status = 0;
            // SAFETY: waits for our own child only, without blocking.
            let found = unsafe { libc::waitpid(self.pid, &raw mut status, libc::WNOHANG) };
            if found == self.pid {
                self.code = Some(if libc::WIFSIGNALED(status) {
                    -i64::from(libc::WTERMSIG(status))
                } else {
                    i64::from(libc::WEXITSTATUS(status))
                });
            } else if found < 0 {
                // Somebody else reaped it (SIGCHLD ignored): the code is not known.
                self.code = Some(-1);
            }
        }
        self.code
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.code.is_none() {
            self.kill();
            let mut status = 0;
            // SAFETY: the child was killed, so the wait ends.
            unsafe { libc::waitpid(self.pid, &raw mut status, 0) };
        }
    }
}

/// One stream of the process.
struct Stream {
    file: File,
    data: Vec<u8>,
    most: usize,
    open: bool,
    over: bool,
}

impl Stream {
    fn new(file: File, most: usize) -> Self {
        Self { file, data: Vec::new(), most, open: true, over: false }
    }

    /// Reads once; only called when `poll` says that it does not block.
    fn read(&mut self) {
        let mut chunk = [0u8; 4096];
        match self.file.read(&mut chunk) {
            Ok(0) | Err(_) => self.open = false,
            Ok(count) => {
                let room = self.most - self.data.len();
                self.data.extend_from_slice(&chunk[..count.min(room)]);
                if count > room {
                    self.over = true;
                    self.open = false;
                }
            }
        }
    }
}

pub(super) fn run(plan: &Plan, limits: &Limits, cancel: &AtomicBool) -> Result<Outcome, Error> {
    let (out, out_end) = pipe()?;
    let (err, err_end) = pipe()?;
    let (status, status_end) = pipe()?;
    let (life, life_end) = line()?;
    let mut process = Process::start(plan, &out_end, &err_end, &status_end, &life_end)?;
    drop((out_end, err_end, status_end, life_end));
    let mut life = Some(life);

    // `status` is closed by the exec of python. What it holds is the step that failed.
    let mut streams = [Stream::new(out, limits.output), Stream::new(err, limits.output), Stream::new(status, 5)];
    let mut deadline = Instant::now() + SETUP;
    let (mut started, mut timed_out) = (false, false);
    while streams.iter().any(|one| one.open) || process.ended().is_none() {
        let open = |at: usize| streams.get(at).filter(|one| one.open).map(|one| one.file.as_raw_fd());
        let line = life.as_ref().map(OwnedFd::as_raw_fd);
        let mut waits = [open(0), open(1), open(2), line].map(|fd| libc::pollfd {
            fd: fd.unwrap_or(-1),
            events: libc::POLLIN,
            revents: 0,
        });
        // SAFETY: the array holds four entries. The short wait looks at the caller and the clock.
        unsafe { libc::poll(waits.as_mut_ptr(), 4, 20) };
        if waits[3].revents != 0
            && let Some(line) = life.take()
        {
            // The process dies with this thread from now on, so it may go on. Its question is
            // read first: a line that is closed with something unread in it is an error there.
            let mut word = [0u8; 1];
            // SAFETY: one byte on the stack; the descriptor is ours, and `poll` saw the
            // question or the end of the process, so nothing blocks.
            unsafe {
                if libc::recv(line.as_raw_fd(), word.as_mut_ptr().cast(), 1, 0) == 1 {
                    libc::send(line.as_raw_fd(), word.as_ptr().cast(), 1, libc::MSG_NOSIGNAL);
                }
            }
        }
        for (stream, wait) in streams.iter_mut().zip(waits) {
            if wait.revents != 0 {
                stream.read();
            }
        }
        // A process that was killed closes the pipe too: that is no start.
        if !started && !timed_out && !streams[2].open && streams[2].data.is_empty() {
            started = true;
            deadline = Instant::now() + Duration::from_secs(limits.seconds);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(Error::failed("sandbox", "the caller stopped waiting; the process was killed"));
        }
        if streams[0].over || streams[1].over {
            process.kill();
        }
        if !timed_out && process.ended().is_none() && Instant::now() >= deadline {
            timed_out = true;
            process.kill();
        }
    }

    let [out, err, status] = streams;
    if let [step, a, b, c, d] = status.data[..] {
        let step = child::STEPS.get(usize::from(step)).copied().unwrap_or("an unknown step");
        let error = std::io::Error::from_raw_os_error(i32::from_le_bytes([a, b, c, d]));
        return Err(refused(format!("{step} failed ({error})")));
    }
    if !started {
        return Err(refused("the isolated process did not start in time"));
    }
    Ok(Outcome {
        code: process.ended().unwrap_or(-1),
        truncated: out.over || err.over,
        stdout: out.data,
        stderr: err.data,
        timed_out,
    })
}
