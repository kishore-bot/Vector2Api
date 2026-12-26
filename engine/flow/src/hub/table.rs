//! The keys of a hub, under its lock.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::{Arc, Weak};

use crate::channel::{End, Home, Inner, Setting};
use crate::outcome::Refused;
use crate::sync::{AtomicUsize, Mutex, Ordering, lock};
use crate::wake::{Later, Wakes};

pub(super) type Shared<T, E> = Arc<Inner<T, E>>;

pub(super) struct Core<K: Hash + Eq + Clone, T, E> {
    pub(super) setting: Setting<T>,
    limit: usize,
    /// The length of the map, to look at without the lock.
    pub(super) count: AtomicUsize,
    pub(super) table: Mutex<Table<K, T, E>>,
}

pub(super) struct Table<K, T, E> {
    pub(super) map: HashMap<K, Entry<T, E>>,
    /// The keys without a reader, the longest first.
    idle: BTreeMap<u64, K>,
    clock: u64,
    pub(super) stopped: bool,
}

pub(super) struct Entry<T, E> {
    pub(super) channel: Shared<T, E>,
    idle: Option<u64>,
}

/// What a step took out of the table: channels and their items are dropped, and
/// wakers woken, after the lock.
pub(super) struct Gone<T, E> {
    channels: Later<Shared<T, E>>,
    wakes: Wakes,
}

impl<T, E> Gone<T, E> {
    pub(super) fn new() -> Self {
        Gone {
            channels: Later::new(),
            wakes: Wakes::new(),
        }
    }

    pub(super) fn drop_all(self) {
        self.wakes.wake_all();
        drop(self.channels);
    }
}

impl<K: Hash + Eq + Clone, T, E> Table<K, T, E> {
    /// The key has a reader now.
    pub(super) fn busy(&mut self, key: &K) {
        if let Some(stamp) = self.map.get_mut(key).and_then(|entry| entry.idle.take()) {
            self.idle.remove(&stamp);
        }
    }

    fn rest(&mut self, key: &K) {
        if let Some(entry) = self.map.get_mut(key)
            && entry.idle.is_none()
        {
            self.clock += 1;
            entry.idle = Some(self.clock);
            self.idle.insert(self.clock, key.clone());
        }
    }

    fn take(&mut self, key: &K) -> Option<Shared<T, E>> {
        let entry = self.map.remove(key)?;
        if let Some(stamp) = entry.idle {
            self.idle.remove(&stamp);
        }
        Some(entry.channel)
    }
}

impl<K, T, E> Core<K, T, E>
where
    K: Hash + Eq + Clone + Send + Sync + 'static,
    T: Send + Sync + 'static,
    E: Send + Sync + 'static,
{
    pub(super) fn new(setting: Setting<T>, keys: usize) -> Self {
        Core {
            setting,
            limit: keys.max(1),
            count: AtomicUsize::new(0),
            table: Mutex::new(Table {
                map: HashMap::new(),
                idle: BTreeMap::new(),
                clock: 0,
                stopped: false,
            }),
        }
    }

    /// The channel of `key`, made if there is none. A new one has no reader yet.
    pub(super) fn obtain(
        this: &Arc<Self>,
        table: &mut Table<K, T, E>,
        key: &K,
        gone: &mut Gone<T, E>,
    ) -> Result<Shared<T, E>, Refused> {
        if table.stopped {
            return Err(Refused::Closed);
        }
        if let Some(entry) = table.map.get(key) {
            return Ok(entry.channel.clone());
        }
        if table.map.len() >= this.limit {
            let Some((_, oldest)) = table.idle.pop_first() else {
                return Err(Refused::Keys(this.limit));
            };
            if let Some(entry) = table.map.remove(&oldest) {
                Self::retire(entry.channel, gone);
            }
        }
        let home = Place {
            hub: Arc::downgrade(this),
            key: key.clone(),
        };
        let channel = Arc::new(Inner::new(this.setting, Some(Box::new(home))));
        let entry = Entry {
            channel: channel.clone(),
            idle: None,
        };
        table.map.insert(key.clone(), entry);
        table.rest(key);
        this.count.store(table.map.len(), Ordering::SeqCst);
        Ok(channel)
    }

    /// Ends a channel that left the table, so that whoever still holds it sees
    /// that and looks again.
    fn retire(channel: Shared<T, E>, gone: &mut Gone<T, E>) {
        let mut state = lock(&channel.state);
        // The unused end is `Closed`: nothing to drop.
        let _ = channel.end_in(&mut state, End::Closed, &mut gone.wakes);
        drop(state);
        gone.channels.push(channel);
    }

    /// Takes `channel` out, if it is still the one of `key`.
    pub(super) fn remove(
        &self,
        table: &mut Table<K, T, E>,
        key: &K,
        channel: &Shared<T, E>,
        gone: &mut Gone<T, E>,
    ) {
        let same = table
            .map
            .get(key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.channel, channel));
        if same && let Some(channel) = table.take(key) {
            Self::retire(channel, gone);
            self.count.store(table.map.len(), Ordering::SeqCst);
        }
    }

    pub(super) fn close_all(&self) {
        let mut table = lock(&self.table);
        table.stopped = true;
        table.idle.clear();
        let map = std::mem::take(&mut table.map);
        self.count.store(0, Ordering::SeqCst);
        drop(table);
        for entry in map.into_values() {
            entry.channel.end(End::Closed);
        }
    }
}

impl<K: Hash + Eq + Clone, T, E> Drop for Core<K, T, E> {
    fn drop(&mut self) {
        let mut wakes = Wakes::new();
        let table = lock(&self.table);
        for entry in table.map.values() {
            let mut state = lock(&entry.channel.state);
            let _ = entry.channel.end_in(&mut state, End::Closed, &mut wakes);
        }
        drop(table);
        wakes.wake_all();
    }
}

/// Where a channel lives, for when its last reader leaves.
struct Place<K: Hash + Eq + Clone, T, E> {
    hub: Weak<Core<K, T, E>>,
    key: K,
}

impl<K, T, E> Home<T, E> for Place<K, T, E>
where
    K: Hash + Eq + Clone + Send + Sync + 'static,
    T: Send + Sync + 'static,
    E: Send + Sync + 'static,
{
    fn reap(&self, channel: &Shared<T, E>) {
        let Some(core) = self.hub.upgrade() else {
            return;
        };
        let mut gone = Gone::new();
        let mut table = lock(&core.table);
        let same = table
            .map
            .get(&self.key)
            .is_some_and(|e| Arc::ptr_eq(&e.channel, channel));
        if same {
            let state = lock(&channel.state);
            // Where items are stored, a reader may have joined since the last
            // one left. Elsewhere the channel has ended and nobody can.
            let unread = state.readers == 0;
            let useless = state.end.is_some() || !core.setting.stay || state.is_empty();
            drop(state);
            if unread && useless {
                core.remove(&mut table, &self.key, channel, &mut gone);
            } else if unread {
                table.rest(&self.key);
            }
        }
        drop(table);
        gone.drop_all();
    }
}
