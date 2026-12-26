//! Writes under one parent wait here instead of conflicting: the check of a link
//! writes the row that it points to. It only helps inside one worker. Between
//! processes the write conflict of the server stays the rule, so nothing is
//! correct because of this queue, and it never gives an error.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{Mutex as Gate, OwnedMutexGuard};
use tokio::time::Instant;

/// The collection and the key of a row, as text.
pub(crate) type Name = (Box<str>, String);

/// A write of more rows than this takes no lock.
const MOST: usize = 64;

struct Entry {
    gate: Arc<Gate<()>>,
    /// Who holds the lock or waits for it.
    users: usize,
}

/// The keys in use, one table for each driver.
#[derive(Default)]
pub(crate) struct Queue {
    table: Mutex<HashMap<Name, Entry>>,
}

/// One user of an entry. The last one removes it, also when a wait is dropped.
struct Place {
    queue: Arc<Queue>,
    name: Name,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut table = self.queue.table();
        if let Some(entry) = table.get_mut(&self.name) {
            entry.users -= 1;
            if entry.users == 0 {
                table.remove(&self.name);
            }
        }
    }
}

/// The lock on one row. The guard is first, so the row is free before the entry goes.
struct Held {
    _guard: OwnedMutexGuard<()>,
    _place: Place,
}

/// What a transaction keeps for the queue. Dropping it frees its rows.
#[derive(Default)]
pub(crate) struct Locks {
    /// A command was sent with the session, so its snapshot has started: a wait
    /// after that would end in a conflict anyway.
    pub sent: bool,
    held: Vec<Held>,
}

impl Queue {
    fn table(&self) -> MutexGuard<'_, HashMap<Name, Entry>> {
        // The table is only counted up and down, so it is whole after a panic.
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock of one row, in the order of arrival.
    async fn take(self: &Arc<Self>, name: Name) -> Held {
        let (gate, place) = {
            let mut table = self.table();
            let entry = table
                .entry(name.clone())
                .or_insert_with(|| Entry { gate: Arc::default(), users: 0 });
            entry.users += 1;
            (Arc::clone(&entry.gate), Place { queue: Arc::clone(self), name })
        };
        Held { _guard: gate.lock_owned().await, _place: place }
    }
}

/// The turn of the statement that a transaction runs now.
pub(crate) struct Turn<'a> {
    pub queue: &'a Arc<Queue>,
    pub locks: &'a mut Locks,
    /// The longest wait for all rows together: less than the limit of the
    /// statement, so that the wait alone never makes it too slow.
    pub cap: Duration,
}

impl Turn<'_> {
    /// Takes every row, in one order for all, so two writes cannot wait for each
    /// other. Only before the first command, and never while rows are held. When
    /// the time is over it goes on without any of them.
    pub(crate) async fn wait(&mut self, names: BTreeSet<Name>) {
        if self.locks.sent || !self.locks.held.is_empty() || names.len() > MOST {
            return;
        }
        let until = Instant::now() + self.cap;
        let mut held = Vec::with_capacity(names.len());
        for name in names {
            let Ok(one) = tokio::time::timeout_at(until, self.queue.take(name)).await else {
                return;
            };
            held.push(one);
        }
        self.locks.held = held;
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;
    use tokio::task::{JoinHandle, yield_now};

    use super::*;

    const LONG: Duration = Duration::from_secs(5);

    fn names(keys: &[&str]) -> BTreeSet<Name> {
        keys.iter().map(|key| (Box::from("posts"), (*key).to_owned())).collect()
    }

    async fn locked(queue: &Arc<Queue>, keys: &[&str], cap: Duration) -> Locks {
        let mut locks = Locks::default();
        Turn { queue, locks: &mut locks, cap }.wait(names(keys)).await;
        locks
    }

    /// A task that waits for `key`, says when it has it, and frees it.
    fn waiter(queue: &Arc<Queue>, who: u8, key: &'static str, got: &mpsc::UnboundedSender<u8>) -> JoinHandle<()> {
        let (queue, got) = (Arc::clone(queue), got.clone());
        tokio::spawn(async move {
            let _locks = locked(&queue, &[key], LONG).await;
            let _ = got.send(who);
        })
    }

    #[tokio::test]
    async fn the_first_to_come_is_served_first() {
        let queue = Arc::new(Queue::default());
        let (got, mut order) = mpsc::unbounded_channel();
        let first = locked(&queue, &["1"], LONG).await;
        let second = waiter(&queue, 2, "1", &got);
        yield_now().await;
        let third = waiter(&queue, 3, "1", &got);
        yield_now().await;
        assert!(order.try_recv().is_err());
        drop(first);
        assert!(second.await.is_ok() && third.await.is_ok());
        assert_eq!((order.recv().await, order.recv().await), (Some(2), Some(3)));
        assert!(queue.table().is_empty());
    }

    #[tokio::test]
    async fn rows_in_opposite_order_do_not_wait_for_each_other() {
        let queue = Arc::new(Queue::default());
        let both = |keys: [&'static str; 2]| {
            let queue = Arc::clone(&queue);
            tokio::spawn(async move {
                for _ in 0..20 {
                    let locks = locked(&queue, &keys, LONG).await;
                    assert_eq!(locks.held.len(), 2);
                    yield_now().await;
                }
            })
        };
        let (one, other) = (both(["a", "b"]), both(["b", "a"]));
        assert!(one.await.is_ok() && other.await.is_ok());
        assert!(queue.table().is_empty());
    }

    #[tokio::test]
    async fn a_dropped_wait_leaves_nothing() {
        let queue = Arc::new(Queue::default());
        let (got, _order) = mpsc::unbounded_channel();
        let first = locked(&queue, &["1"], LONG).await;
        let second = waiter(&queue, 2, "1", &got);
        yield_now().await;
        second.abort();
        assert!(second.await.is_err());
        assert_eq!(queue.table().values().map(|entry| entry.users).sum::<usize>(), 1);
        drop(first);
        assert!(queue.table().is_empty());
    }

    #[tokio::test]
    async fn after_its_time_a_write_goes_on_without_a_lock() {
        let queue = Arc::new(Queue::default());
        let first = locked(&queue, &["2"], LONG).await;
        // "1" is free and taken, then given back because "2" is not.
        let second = locked(&queue, &["1", "2"], Duration::from_millis(20)).await;
        assert!(second.held.is_empty());
        assert_eq!(queue.table().len(), 1);
        drop(first);
        assert!(queue.table().is_empty());
    }

    #[tokio::test]
    async fn no_lock_for_too_many_rows_or_after_a_command() {
        let queue = Arc::new(Queue::default());
        let many: Vec<String> = (0..=MOST).map(|n| n.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(locked(&queue, &many, LONG).await.held.is_empty());
        let mut locks = Locks { sent: true, held: Vec::new() };
        Turn { queue: &queue, locks: &mut locks, cap: LONG }.wait(names(&["1"])).await;
        assert!(locks.held.is_empty() && queue.table().is_empty());
    }
}
