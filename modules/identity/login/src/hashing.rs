//! Password hashes run on blocking threads, a few at once, with a bounded queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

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
    /// How long a hash of today's cost has lately taken here, in microseconds.
    usual: Arc<AtomicU64>,
}

fn note(usual: &AtomicU64, took: Duration) {
    let took = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
    let before = usual.load(Ordering::Relaxed);
    // A value lost to another thread is one sample of many.
    usual.store(if before == 0 { took } else { (before / 8 * 7).saturating_add(took / 8) }, Ordering::Relaxed);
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
            usual: Arc::default(),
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
        let usual = Arc::clone(&self.usual);
        self.run(move || {
            let started = Instant::now();
            let made = password::hash(password.expose(), cost);
            note(&usual, started.elapsed());
            made
        })
        .await?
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
        let usual = Arc::clone(&self.usual);
        let mut checked = self
            .run(move || {
                let started = Instant::now();
                let checked = password::check(password.expose(), &stored, cost);
                // One that is too long is refused before any work, for every name.
                if password.expose().len() <= password::MAX_BYTES {
                    if password::of_today(&stored, cost) {
                        note(&usual, started.elapsed());
                    } else {
                        // An older or cheaper hash answers sooner than an unknown
                        // name would: the rest is waited here, in its seat.
                        let usual = Duration::from_micros(usual.load(Ordering::Relaxed));
                        std::thread::sleep(usual.saturating_sub(started.elapsed()));
                    }
                }
                checked
            })
            .await?;
        checked.matches &= known;
        Ok(checked)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    async fn timed(hashing: &Hashing, password: &str, stored: Option<&str>, today: Cost) -> (Duration, bool) {
        let started = Instant::now();
        let checked = hashing.check(&Secret::new(password.to_owned()), stored, today).await.expect("checked");
        (started.elapsed(), checked.matches)
    }

    #[tokio::test]
    async fn an_older_cheaper_hash_answers_no_faster_than_an_unknown_name() {
        let today = Cost { memory_kib: 4096, rounds: 4 };
        let old = password::hash("the right one", Cost { memory_kib: 64, rounds: 1 }).expect("a hash");
        let hashing = Hashing::new(2);
        hashing.dummy(today).await.expect("made at the start");
        let (unknown, _) = timed(&hashing, "a wrong one", None, today).await;
        // What an old hash is padded to: compared with it, a busy computer changes nothing.
        let usual = || Duration::from_micros(hashing.usual.load(Ordering::Relaxed));
        let least = usual();
        assert!(least > Duration::ZERO);
        let (wrong, matched) = timed(&hashing, "a wrong one", Some(&old), today).await;
        assert!(!matched && wrong >= least, "old {wrong:?}, usual {least:?}");
        let (right, matched) = timed(&hashing, "the right one", Some(&old), today).await;
        assert!(matched && right >= least, "old {right:?}, usual {least:?}");
        println!("unknown {unknown:?}, an old hash wrong {wrong:?}, right {right:?}");
    }
}
