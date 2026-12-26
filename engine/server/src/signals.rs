//! Stop requests from the system: SIGTERM and SIGINT, or Ctrl+C and Ctrl+Break
//! on Windows.

use std::io;

#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
#[cfg(windows)]
use tokio::signal::windows::{CtrlBreak, CtrlC, ctrl_break, ctrl_c};

#[cfg(unix)]
pub struct Signals(Signal, Signal);
#[cfg(windows)]
pub struct Signals(CtrlC, CtrlBreak);

impl Signals {
    /// Must be called inside a Tokio runtime.
    pub fn listen() -> io::Result<Self> {
        #[cfg(unix)]
        let both = Self(
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
        );
        #[cfg(windows)]
        let both = Self(ctrl_c()?, ctrl_break()?);
        Ok(both)
    }

    /// Waits for the next one. There can always be another.
    pub async fn next(&mut self) -> bool {
        tokio::select! {
            _ = self.0.recv() => {}
            _ = self.1.recv() => {}
        }
        true
    }
}
