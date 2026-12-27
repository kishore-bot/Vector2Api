//! Starts a program under the guard, and runs short ones to their end with a
//! time limit and a limit of output.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::{self, JoinHandle};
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
    let out = keep_end(out);
    let errors = keep_end(errors);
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
    done.out = out.join().unwrap_or_default();
    done.errors = errors.join().unwrap_or_default();
    Ok(done)
}

fn keep_end(mut from: impl Read + Send + 'static) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(read @ 1..) = from.read(&mut chunk) {
            kept.extend_from_slice(&chunk[..read]);
            if kept.len() > 2 * MAX_OUTPUT {
                kept.drain(..kept.len() - MAX_OUTPUT);
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}
