//! Starts a program under the guard, and runs short ones to their end with a
//! time limit and a limit of output.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// The guard's exit code when the program could not be started.
pub const NOT_STARTED: i32 = 127;

/// The end of the output is kept: the answer is the last line.
pub const MAX_OUTPUT: usize = 8 << 20;
const TICK: Duration = Duration::from_millis(20);
/// The guard needs its grace time before it may be killed itself.
const GUARD_WAIT: Duration = Duration::from_secs(10);

pub struct Spec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub folder: PathBuf,
    pub env: Vec<(&'static str, String)>,
    pub input: Vec<u8>,
}

/// A running program. Dropping the life line ends it.
pub struct Running {
    guard: Child,
    life: Option<ChildStdin>,
}

impl Running {
    pub fn start(spec: &Spec) -> io::Result<(Self, ChildStdout, ChildStderr)> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("guard")
            .arg("--")
            .arg(&spec.program)
            .args(&spec.args)
            .current_dir(&spec.folder)
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("NO_COLOR", "1")
            // Only a `call` with a chosen identity gets a token.
            .env_remove("VECTOR_TOKEN")
            .envs(spec.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A signal to the group of the server must not end the guard before
        // it has ended its program.
        crate::guard::own_group(&mut command);
        let mut guard = command.spawn()?;
        let mut life = guard
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no input pipe"))?;
        let out = guard
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no output pipe"))?;
        let errors = guard
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no error pipe"))?;
        writeln!(life, "{}", spec.input.len())?;
        life.write_all(&spec.input)?;
        life.flush()?;
        Ok((
            Self {
                guard,
                life: Some(life),
            },
            out,
            errors,
        ))
    }

    /// Asks it to stop. It ends soon after.
    pub fn stop(&mut self) {
        self.life = None;
    }

    pub fn exit_code(&mut self) -> Option<i32> {
        self.guard
            .try_wait()
            .ok()
            .flatten()
            .map(|status| status.code().unwrap_or(1))
    }

    /// Stops it and waits until it has ended.
    pub fn finish(&mut self) {
        self.stop();
        let until = Instant::now() + GUARD_WAIT;
        while matches!(self.guard.try_wait(), Ok(None)) {
            if Instant::now() > until {
                let _ = self.guard.kill();
                let _ = self.guard.wait();
                return;
            }
            thread::sleep(TICK);
        }
    }
}

#[derive(Debug, Default)]
pub struct Done {
    pub out: String,
    pub errors: String,
    pub timed_out: bool,
    /// The exit code, when it ended by itself.
    pub code: Option<i32>,
    /// A newer job took its place; the output is not to be used.
    pub dropped: bool,
    /// When the program was started.
    pub started: Option<std::time::SystemTime>,
}

pub fn to_end(spec: &Spec, limit: Duration, dropped: &dyn Fn() -> bool) -> io::Result<Done> {
    let started = std::time::SystemTime::now();
    let (mut running, out, errors) = Running::start(spec)?;
    let out = Kept::of(out);
    let errors = Kept::of(errors);
    let until = Instant::now() + limit;
    let mut done = Done {
        started: Some(started),
        ..Done::default()
    };
    while running.exit_code().is_none() {
        done.dropped = dropped();
        done.timed_out = Instant::now() > until;
        if done.dropped || done.timed_out {
            break;
        }
        thread::sleep(TICK);
    }
    done.code = running.exit_code();
    running.finish();
    let until = Instant::now() + LAST_WORDS;
    done.out = out.take(until);
    done.errors = errors.take(until);
    Ok(done)
}

/// How long the rest of the output may take after the program has ended. One
/// that it started and left behind can hold the pipe open for ever.
pub const LAST_WORDS: Duration = Duration::from_secs(2);

/// The end of an output, read on a thread.
struct Kept {
    bytes: Arc<Mutex<Vec<u8>>>,
    ended: Receiver<()>,
}

impl Kept {
    fn of(mut from: impl Read + Send + 'static) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (end, ended) = mpsc::channel();
        let into = Arc::clone(&bytes);
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(read @ 1..) = from.read(&mut chunk) {
                let mut kept = into.lock().unwrap_or_else(PoisonError::into_inner);
                kept.extend_from_slice(&chunk[..read]);
                if kept.len() > 2 * MAX_OUTPUT {
                    let over = kept.len() - MAX_OUTPUT;
                    kept.drain(..over);
                }
            }
            let _ = end.send(());
        });
        Self { bytes, ended }
    }

    /// What was read, when the output ends or at the latest at `until`.
    fn take(self, until: Instant) -> String {
        let _ = self.ended.recv_timeout(until.saturating_duration_since(Instant::now()));
        let kept = std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner));
        String::from_utf8_lossy(&kept).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};
    use std::time::{Duration, Instant};

    use super::Kept;

    /// Says a word and then stays open, as a program that was left behind.
    struct Held(bool);

    impl Read for Held {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, false) {
                into[..4].copy_from_slice(b"said");
                return Ok(4);
            }
            std::thread::sleep(Duration::from_secs(600));
            Ok(0)
        }
    }

    #[test]
    fn an_output_that_stays_open_does_not_hold_the_answer() {
        let (held, ended) = (Kept::of(Held(true)), Kept::of(&b"all"[..]));
        let start = Instant::now();
        let until = start + Duration::from_millis(200);
        assert_eq!(held.take(until), "said");
        assert_eq!(ended.take(until), "all");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
