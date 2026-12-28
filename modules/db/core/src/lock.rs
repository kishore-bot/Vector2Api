//! `lock=` of a command: one transaction at a time for a name and a tenant.
//! The database holds the lock itself, until the transaction ends. Here are the
//! number of the lock and the line in this process: at most two transactions of
//! a process have a connection for one lock, the one that works and the next one,
//! which waits in the database and so starts without a pause. The others wait
//! here, without a connection, so a loud tenant cannot empty the pool.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::driver::Fault;

/// Transactions of one process that have a connection for one lock.
const PLACES: usize = 2;
/// The most that wait in this process for one lock.
const LINE: usize = 1024;

/// The number of the lock in the database: the same in every process and build.
/// Each part has its length before it, and "no tenant" differs from an empty one.
#[must_use]
pub fn lock_key(name: &str, tenant: Option<&str>) -> i64 {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(b"vector2.lock/1");
    for part in [Some(name), tenant] {
        match part {
            Some(text) => {
                hash.update(&[1]);
                hash.update(&(text.len() as u64).to_be_bytes());
                hash.update(text.as_bytes());
            }
            None => hash.update(&[0]),
        }
    }
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.finish().as_ref()[..8]);
    i64::from_be_bytes(first)
}

/// The lines of this process, by lock. An entry is gone when nobody uses it.
#[derive(Default)]
pub(crate) struct Turns {
    lines: Mutex<HashMap<i64, Arc<Semaphore>>>,
}

/// A place in a line, waiting or served. Dropping it gives the place back.
pub(crate) struct Turn {
    permit: Option<OwnedSemaphorePermit>,
    line: Option<Arc<Semaphore>>,
    key: i64,
    turns: Arc<Turns>,
}

impl Turns {
    fn lines(&self) -> MutexGuard<'_, HashMap<i64, Arc<Semaphore>>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a place, first come, first served, at most `limit`.
    pub(crate) async fn take(self: &Arc<Self>, key: i64, limit: Duration) -> Result<Turn, Fault> {
        let line = {
            let mut lines = self.lines();
            let line = lines.entry(key).or_insert_with(|| Arc::new(Semaphore::new(PLACES)));
            // The table holds one of them, and each user two: the place and its
            // wait or permit.
            if Arc::strong_count(line) > 2 * (PLACES + LINE) {
                return Err(Fault::Unavailable("too many requests wait for one lock".into()));
            }
            Arc::clone(line)
        };
        // Made before the wait, so that a caller who leaves also leaves the line.
        let mut turn = Turn { permit: None, line: Some(Arc::clone(&line)), key, turns: Arc::clone(self) };
        match tokio::time::timeout(limit, line.acquire_owned()).await {
            Ok(Ok(permit)) => {
                turn.permit = Some(permit);
                Ok(turn)
            }
            _ => Err(Fault::Unavailable("the lock of this command was not free in time".into())),
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // The permit holds the semaphore, so it goes first.
        drop(self.permit.take());
        let mut lines = self.turns.lines();
        drop(self.line.take());
        if lines.get(&self.key).is_some_and(|line| Arc::strong_count(line) == 1) {
            lines.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(20);

    #[test]
    fn a_key_differs_by_name_and_tenant_and_stays_the_same() {
        let keys = [
            lock_key("tasks", None),
            lock_key("tasks", Some("")),
            lock_key("tasks", Some("a")),
            lock_key("task", Some("sa")),
            lock_key("tasks", Some("b")),
        ];
        for (at, key) in keys.iter().enumerate() {
            assert!(!keys[at + 1..].contains(key));
        }
        assert_eq!(lock_key("tasks", Some("a")), keys[2]);
    }

    #[tokio::test]
    async fn two_have_a_place_and_the_table_empties() {
        let turns = Arc::new(Turns::default());
        let first = turns.take(1, SHORT).await.expect("first");
        let second = turns.take(1, SHORT).await.expect("second");
        assert!(matches!(turns.take(1, SHORT).await, Err(Fault::Unavailable(_))));
        let other = turns.take(2, SHORT).await.expect("another lock does not wait");
        drop(first);
        let third = turns.take(1, SHORT).await.expect("a place is free");
        drop((second, third, other));
        assert!(turns.lines().is_empty());
    }
}
