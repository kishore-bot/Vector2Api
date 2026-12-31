//! A program that runs on: the app under `dev`, and the Pulse lines. Its lines
//! come to the server as they are written.

use std::io::{self, BufReader, Read};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use super::clean;
use super::tool::{LAST_WORDS, Running, Spec};

/// Ends the program when dropped. `stop` only asks: the end is told with
/// `Told::Ended`.
pub struct Live {
    stop: mpsc::Sender<()>,
    done: Receiver<()>,
}

pub enum Told {
    Line { line: String, error: bool },
    Ended(i32),
}

impl Live {
    pub fn start(
        spec: &Spec,
        tell: impl Fn(Told) -> bool + Clone + Send + 'static,
    ) -> io::Result<Self> {
        let (mut running, out, errors) = Running::start(spec)?;
        let readers = [
            read(Box::new(out), false, tell.clone()),
            read(Box::new(errors), true, tell.clone()),
        ];
        let (stop, stopped) = mpsc::channel::<()>();
        let (finished, done) = mpsc::channel();
        thread::spawn(move || {
            let code = loop {
                if let Some(code) = running.exit_code() {
                    break code;
                }
                // A message or a dropped sender: both mean stop.
                if !matches!(
                    stopped.recv_timeout(Duration::from_millis(50)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    running.finish();
                    break running.exit_code().unwrap_or(1);
                }
            };
            let _ = finished.send(());
            // Not for ever: a program that was left behind can hold the pipe.
            let until = Instant::now() + LAST_WORDS;
            while readers.iter().any(|reader| !reader.is_finished()) && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
            }
            tell(Told::Ended(code));
        });
        Ok(Self { stop, done })
    }

    pub fn stop(&self) {
        let _ = self.stop.send(());
    }

    /// Stops and waits, for the end of the server.
    pub fn end(self) {
        self.stop();
        let _ = self.done.recv_timeout(Duration::from_secs(12));
    }
}

fn read(
    from: Box<dyn Read + Send>,
    error: bool,
    tell: impl Fn(Told) -> bool + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let _ = clean::lines(BufReader::new(from), |line| {
            tell(Told::Line { line, error })
        });
    })
}
