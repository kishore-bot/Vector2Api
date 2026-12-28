//! One flush of the log for all who wait for it, for `lock=` with an early lock.
//!
//! A caller committed without waiting for the disk. It may be told "done" when a
//! flush that started after its commit has succeeded. States:
//! - a flush that was running already does not count; the next one is waited for;
//! - at most one runs; the first waiter for the next one runs it, the others read
//!   what it said (no task of its own);
//! - the one who runs it leaves: nothing is written down, the next waiter runs one;
//! - it fails: exactly those whom it would have served get the fault. Never
//!   `Contended`: the commit is done, so nothing may run again.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::driver::Fault;

/// The number of the last finished flush and what it said.
struct Last {
    number: u64,
    said: Result<u64, Fault>,
}

pub(crate) struct Flusher {
    /// Flushes that were started.
    started: AtomicU64,
    /// Held by the one who flushes.
    last: tokio::sync::Mutex<Last>,
}

impl Default for Flusher {
    fn default() -> Self {
        Self { started: AtomicU64::new(0), last: tokio::sync::Mutex::new(Last { number: 0, said: Ok(0) }) }
    }
}

impl Flusher {
    /// Waits until a flush that starts from now on has ended, and gives what it
    /// gave: the number that [`crate::driver::Driver::flush`] says.
    ///
    /// # Errors
    /// `Unavailable`: the flush failed, so nobody knows whether the commit is on
    /// the disk, as after a lost COMMIT.
    pub(crate) async fn covered(&self, flush: impl AsyncFnOnce() -> Result<u64, Fault>) -> Result<u64, Fault> {
        let need = self.started.load(Ordering::SeqCst) + 1;
        let mut last = self.last.lock().await;
        if last.number >= need {
            return last.said.clone();
        }
        let number = self.started.fetch_add(1, Ordering::SeqCst) + 1;
        let said = flush().await.map_err(|fault| Fault::Unavailable(format!("the commit is not confirmed on disk: {fault:?}")));
        *last = Last { number, said: said.clone() };
        said
    }

    pub(crate) fn count(&self) -> u64 {
        self.started.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests;
