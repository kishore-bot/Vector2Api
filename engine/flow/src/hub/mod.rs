//! Channels by key (the tenant): a reader of one key never gets an item of
//! another.
//!
//! A channel is made with the first reader of its key, or with the first send
//! when the setting stores items, and goes with the last reader, unless it
//! stores items. The number of keys has a limit: the key that has had no reader
//! for the longest time goes first, and when all are read, a new one is refused.
//!
//! Costs: a send or a join takes the one lock of the hub for a lookup, then the
//! lock of the channel. A send into a hub that stores nothing and has no reader
//! at all is one atomic load. The order of the two locks is always hub, then
//! channel.

mod send;
mod table;

use std::fmt;
use std::hash::Hash;
use std::sync::Arc;

use table::{Core, Gone};

use crate::channel::{Producer, Reader, Setting};
use crate::outcome::Refused;
use crate::sync::{Ordering, lock};

/// What [`Hub::share`] gives: the reader, and the producer for the first one.
type Sharing<T, E> = Result<(Reader<T, E>, Option<Producer<T, E>>), Refused>;

/// A handle to a hub. Clones share it. When the last one is dropped, every
/// channel closes.
pub struct Hub<K, T, E = String>
where
    K: Hash + Eq + Clone,
{
    core: Arc<Core<K, T, E>>,
}

impl<K, T, E> Hub<K, T, E>
where
    K: Hash + Eq + Clone + Send + Sync + 'static,
    T: Send + Sync + 'static,
    E: Send + Sync + 'static,
{
    /// `setting` counts for every channel, `keys` is the most keys at once.
    pub fn new(setting: Setting<T>, keys: usize) -> Self {
        Hub {
            core: Arc::new(Core::new(setting, keys)),
        }
    }

    /// A reader of the channel of `key`.
    pub fn join(&self, key: &K) -> Result<Reader<T, E>, Refused> {
        self.enter(key, Reader::join)
    }

    /// A reader of the channel of `key`, and the producer if the channel has
    /// none yet: one computation for all readers of a key. The reader is
    /// attached before the producer sends anything.
    ///
    /// Where nothing is stored (`only_while_read`), the channel ends the moment
    /// its last reader leaves. A call at the same time either joins before that
    /// and the producer lives on, or gets a new channel and a new producer.
    pub fn share(&self, key: &K) -> Sharing<T, E> {
        self.enter(key, |channel| {
            let (reader, first) = Reader::join_to_produce(channel)?;
            Ok((reader, first.then(|| Producer::new(channel.clone()))))
        })
    }

    fn enter<R>(
        &self,
        key: &K,
        join: impl Fn(&table::Shared<T, E>) -> Result<R, Refused>,
    ) -> Result<R, Refused> {
        let mut gone = Gone::new();
        let mut table = lock(&self.core.table);
        // Twice at most: a producer, or the last reader that leaves, may end a
        // channel at any time without the lock of the hub. The channel made in
        // the second turn cannot end: nobody else has it yet.
        let joined = loop {
            let channel = match Core::obtain(&self.core, &mut table, key, &mut gone) {
                Ok(channel) => channel,
                Err(refused) => break Err(refused),
            };
            match join(&channel) {
                Err(Refused::Closed) => self.core.remove(&mut table, key, &channel, &mut gone),
                joined => {
                    if joined.is_ok() {
                        table.busy(key);
                    }
                    break joined;
                }
            }
        };
        drop(table);
        gone.drop_all();
        joined
    }

    /// How many keys have a channel now.
    pub fn keys(&self) -> usize {
        self.core.count.load(Ordering::SeqCst)
    }

    /// Whether `close_all` was called.
    pub fn is_closed(&self) -> bool {
        lock(&self.core.table).stopped
    }

    /// For the stop of the app: every reader gets what it holds, then the end.
    /// Later joins are refused. A later send reaches nobody: it is refused
    /// where the setting stores items, and dropped where it does not.
    pub fn close_all(&self) {
        self.core.close_all();
    }
}

impl<K: Hash + Eq + Clone, T, E> Clone for Hub<K, T, E> {
    fn clone(&self) -> Self {
        Hub {
            core: self.core.clone(),
        }
    }
}

impl<K: Hash + Eq + Clone, T, E> fmt::Debug for Hub<K, T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub")
            .field("setting", &self.core.setting)
            .finish()
    }
}
