//! The process of the app. It gets one call a line on its input and answers one
//! line. Silence past the limit is a hang; the end of its output is a crash.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The longest line that is read, far above the largest answer of a test.
const MAX_LINE: u64 = 16 << 20;

/// Makes the command of a new process. `true`: the first one, which makes the
/// database files.
pub type Start<'a> = dyn Fn(bool) -> Command + 'a;

pub(super) enum Heard {
    Line(Value),
    /// Nothing within the limit.
    Silent,
    /// The process ended.
    Gone,
}

pub(super) struct Worker {
    child: Child,
    /// Written from a thread of its own, so a stuck process never stops the parent.
    calls: Sender<String>,
    lines: Receiver<Value>,
}

impl Worker {
    pub(super) fn start(mut command: Command) -> Result<Self, String> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().map_err(|error| format!("the process of the app cannot start: {error}"))?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("the process of the app has no pipes".to_owned());
        };
        let (calls, to_write) = channel::<String>();
        thread::spawn(move || {
            for line in to_write {
                if writeln!(input, "{line}").and_then(|()| input.flush()).is_err() {
                    break;
                }
            }
        });
        let (heard, lines) = channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            let mut line = Vec::new();
            loop {
                line.clear();
                match output.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                // What is not a message is passed over.
                if let Ok(value @ Value::Object(_)) = serde_json::from_slice(&line)
                    && heard.send(value).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self { child, calls, lines })
    }

    pub(super) fn send(&self, line: String) {
        // A process that ended is seen by `hear`.
        let _ = self.calls.send(line);
    }

    pub(super) fn hear(&mut self, limit: Duration) -> Heard {
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(value) => return Heard::Line(value),
                Err(RecvTimeoutError::Disconnected) => return Heard::Gone,
                // A process that the app started may hold the pipe of a dead one.
                Err(RecvTimeoutError::Timeout) if matches!(self.child.try_wait(), Ok(Some(_))) => {
                    return match self.lines.recv_timeout(Duration::from_millis(100)) {
                        Ok(value) => Heard::Line(value),
                        Err(_) => Heard::Gone,
                    };
                }
                Err(RecvTimeoutError::Timeout) if left.is_zero() => return Heard::Silent,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Drop for Worker {
    /// Ends the process. With `--kill-child` all it started ends with it.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
