//! Sending to the channel of a key.

use std::hash::Hash;
use std::sync::Arc;

use super::Hub;
use super::table::{Core, Gone};
use crate::MAX_ITEM;
use crate::outcome::{Refused, SendError};
use crate::sync::{Ordering, lock};

impl<K, T, E> Hub<K, T, E>
where
    K: Hash + Eq + Clone + Send + Sync + 'static,
    T: Send + Sync + 'static,
    E: Send + Sync + 'static,
{
    /// Whether a send to `key` would reach anybody or be stored. Ask before the
    /// work of making an item.
    pub fn wanted(&self, key: &K) -> bool {
        if !self.core.setting.stay && self.core.count.load(Ordering::SeqCst) == 0 {
            return false;
        }
        let table = lock(&self.core.table);
        !table.stopped && (self.core.setting.stay || table.map.contains_key(key))
    }

    /// Gives the item to the readers of `key` without waiting.
    pub fn send(&self, key: &K, item: impl Into<Arc<T>>) -> Result<(), Refused> {
        let stay = self.core.setting.stay;
        if !stay && self.core.count.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let item = item.into();
        let size = (self.core.setting.size)(&item);
        if size > MAX_ITEM {
            return Err(Refused::TooLarge(size));
        }
        loop {
            let mut gone = Gone::new();
            let mut table = lock(&self.core.table);
            let found = if table.stopped {
                Err(Refused::Closed)
            } else if stay {
                Core::obtain(&self.core, &mut table, key, &mut gone).map(Some)
            } else {
                Ok(table.map.get(key).map(|entry| entry.channel.clone()))
            };
            drop(table);
            gone.drop_all();
            let Some(channel) = found? else {
                return Ok(());
            };
            match channel.send(item.clone()) {
                Ok(()) => return Ok(()),
                Err(SendError::TooLarge(size)) => return Err(Refused::TooLarge(size)),
                // It ended between the lookup and the send. Take it out and
                // look again, so that the item is not lost.
                Err(SendError::Closed) => {
                    let mut gone = Gone::new();
                    let mut table = lock(&self.core.table);
                    self.core.remove(&mut table, key, &channel, &mut gone);
                    drop(table);
                    gone.drop_all();
                }
            }
        }
    }
}
