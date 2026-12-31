//! Password hashes run on blocking threads, a few at once, with a bounded queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{OnceCell, Semaphore};

use crate::fault::Fault;
use crate::rules::password::{self, Checked, Cost};
use crate::secret::Secret;

/// Hashes that may wait; more are refused, so a flood cannot fill the module.
const WAITING: usize = 32;

pub(crate) struct Hashing {
    permits: Arc<Semaphore>,
    open: AtomicUsize,
    limit: usize,
    /// A hash of a random password: an unknown name costs the same work.
    dummy: OnceCell<String>,
}

/// Counts one hash that runs or waits, also when the request is cancelled.
struct Seat<'a>(&'a AtomicUsize);

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Hashing {
    pub(crate) fn new(at_once: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(at_once)),
            open: AtomicUsize::new(0),
            limit: at_once + WAITING,
            dummy: OnceCell::new(),
        }
    }

    /// As if so many hashes ran and waited that the next one is refused.
    #[cfg(test)]
    pub(crate) fn full(&self, full: bool) {
        self.open.store(if full { self.limit } else { 0 }, Ordering::Relaxed);
    }

    async fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T, Fault> {
        let busy = Fault::Unavailable("Too many logins at once. Try again.");
        let taken = self.open.fetch_add(1, Ordering::Relaxed);
        let _seat = Seat(&self.open);
        if taken >= self.limit {
            return Err(busy);
        }
        let permit = Arc::clone(&self.permits).acquire_owned().await.map_err(|_| busy)?;
        // The permit goes into the thread: a cancelled request does not free it early.
        let done = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        });
        done.await.map_err(|_| Fault::internal("a password hash did not end"))
    }

    pub(crate) async fn hash(&self, password: &Secret, cost: Cost) -> Result<String, Fault> {
        let password = password.clone();
        self.run(move || password::hash(password.expose(), cost)).await?
    }

    /// Made at the start, so the first unknown name costs one hash like any other.
    pub(crate) async fn dummy(&self, cost: Cost) -> Result<&str, Fault> {
        let made = self.dummy.get_or_try_init(|| async {
            let password = Secret::new(crate::crypto::random_token::<24>()?);
            self.hash(&password, cost).await
        });
        made.await.map(String::as_str)
    }

    /// Without a stored hash the work is the same and the answer is no.
    pub(crate) async fn check(&self, password: &Secret, stored: Option<&str>, cost: Cost) -> Result<Checked, Fault> {
        let known = stored.is_some();
        let stored = match stored {
            Some(stored) => stored.to_owned(),
            None => self.dummy(cost).await?.to_owned(),
        };
        let password = password.clone();
        let mut checked = self.run(move || password::check(password.expose(), &stored, cost)).await?;
        checked.matches &= known;
        Ok(checked)
    }
}
