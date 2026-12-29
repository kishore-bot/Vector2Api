//! What this crate needs from a driver: run SQL text, get text back. The driver
//! crate implements it. This crate never names a driver.

use std::future::Future;
use std::time::Duration;

pub trait Sql: Send {
    /// Runs `sql` with `args` as `$1`, `$2`, ... and returns every row as text.
    /// A NULL comes back as an empty text: the statements here never return NULL.
    /// An `Err` is the database text, for the log only.
    fn rows(
        &mut self,
        sql: &str,
        args: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send;

    /// Runs `statement`, and `renew` every `every` on a second connection for as
    /// long as it runs, so a lock with a short time outlives a long statement.
    /// A database whose lock ends with its connection needs no renewal.
    fn rows_held(
        &mut self,
        statement: &str,
        renew: &str,
        every: Duration,
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        let _ = (renew, every);
        self.rows(statement, &[])
    }

    /// Waits before a lock is tried again. A driver with a runtime overrides this,
    /// so that the thread is not held.
    fn pause(&mut self, time: Duration) -> impl Future<Output = ()> + Send {
        std::thread::sleep(time);
        std::future::ready(())
    }

    /// True when `error` of `rows` says that only a lock was in the way, so the
    /// same transaction may be tried again. The PostgreSQL driver words such a
    /// fault `Contended(...)`, in any server language.
    fn is_lock_error(&self, error: &str) -> bool {
        error.starts_with("Contended(")
    }
}

/// Runs `work` while `beat`, which never ends by itself, runs beside it in the
/// same task. `beat` stops with `work`.
pub async fn beside<W: Future, B: Future>(work: W, beat: B) -> W::Output {
    let mut work = std::pin::pin!(work);
    let mut beat = std::pin::pin!(beat);
    let mut ended = false;
    std::future::poll_fn(move |cx| {
        if let std::task::Poll::Ready(out) = work.as_mut().poll(cx) {
            return std::task::Poll::Ready(out);
        }
        ended = ended || beat.as_mut().poll(cx).is_ready();
        std::task::Poll::Pending
    })
    .await
}
