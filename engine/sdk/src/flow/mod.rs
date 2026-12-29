//! Flows of a module: the ones it gives ([`give`] on the threads of the engine,
//! [`drive`] on the thread of the instance) and the ones it reads ([`read`]).
//!
//! The table holds the reading end of each flow that is given. An ask for items
//! takes the reader out, so there is one ask at a time, and nothing is read
//! while a lock is held. Items that are ready go out on the thread of the engine
//! that asks, without a hop to the thread of the instance.

mod block;
mod drive;
mod feed;
mod give;
mod read;
mod shape;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

use v2_flow::{Limits, PipeReader, PipeSender};

use crate::error::Error;
use crate::value::Val;

pub(crate) use drive::Driver;
pub use feed::Feed;
pub use give::Out;
pub use read::{Block, Flow, Reader};
pub use shape::{Shaped, Step};

/// The writing end of a flow that this module gives.
pub(crate) type Sender = PipeSender<Val, Error>;
/// The reading end of it.
pub(crate) type Receiver = PipeReader<Val, Error>;

/// The most flows that one instance gives at once. The engine allows fewer for a
/// module, so this only stops flows that nobody has asked for yet.
const MAX_FLOWS: usize = 1024;
/// Locks of the table, so that flows do not wait for each other.
const SHARDS: usize = 8;

/// A flow that is given: its reader, or `None` while an ask has it.
type Shard = Mutex<HashMap<u64, Option<Receiver>>>;

/// The flows that an instance gives, by their number. A number is never used
/// twice. No pipe is closed or dropped while a lock is held.
#[derive(Default)]
pub(crate) struct Flows {
    shards: [Shard; SHARDS],
    last: AtomicU64,
    open: AtomicUsize,
}

/// Why an ask did not get the reader.
pub(crate) enum Denied {
    /// Another ask waits on this flow.
    Busy,
    /// Never opened, ended or closed.
    Gone,
}

impl Flows {
    fn shard(&self, number: u64) -> MutexGuard<'_, HashMap<u64, Option<Receiver>>> {
        self.shards[number as usize % SHARDS].lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the reader of a new flow, and gives its number. `None` when the
    /// instance gives as many flows as it may.
    pub(crate) fn insert(&self, reader: Receiver) -> Option<u64> {
        if self.open.fetch_add(1, Relaxed) >= MAX_FLOWS {
            self.open.fetch_sub(1, Relaxed);
            return None;
        }
        let number = self.last.fetch_add(1, Relaxed) + 1;
        self.shard(number).insert(number, Some(reader));
        Some(number)
    }

    /// Takes the reader for one ask.
    pub(crate) fn take(&self, number: u64) -> Result<Receiver, Denied> {
        match self.shard(number).get_mut(&number) {
            Some(slot) => slot.take().ok_or(Denied::Busy),
            None => Err(Denied::Gone),
        }
    }

    /// Puts the reader back after an ask. A flow that was closed meanwhile has no
    /// place any more, so its reader is dropped, after the lock.
    pub(crate) fn put_back(&self, number: u64, reader: Receiver) {
        let mut shard = self.shard(number);
        match shard.get_mut(&number) {
            Some(slot) => *slot = Some(reader),
            None => {
                drop(shard);
                drop(reader);
            }
        }
    }

    pub(crate) fn contains(&self, number: u64) -> bool {
        self.shard(number).contains_key(&number)
    }

    /// Ends a flow. False when it had ended already.
    pub(crate) fn close(&self, number: u64) -> bool {
        let removed = self.shard(number).remove(&number);
        match removed {
            Some(reader) => {
                self.open.fetch_sub(1, Relaxed);
                drop(reader);
                true
            }
            None => false,
        }
    }

    /// Ends every flow: the module closes.
    pub(crate) fn close_all(&self) {
        for shard in &self.shards {
            let taken = std::mem::take(&mut *shard.lock().unwrap_or_else(PoisonError::into_inner));
            self.open.fetch_sub(taken.len(), Relaxed);
            drop(taken);
        }
    }
}

/// The bytes that an item holds, for the limit of a flow. A list counts 16 bytes
/// for each of its items too.
fn size(value: &Val) -> usize {
    match value {
        Val::Text(text) => text.len(),
        Val::Bytes(bytes) => bytes.len(),
        Val::List(items) => items.iter().map(|item| 16 + size(item)).sum(),
        Val::Null | Val::Bool(_) | Val::Int(_) | Val::Float(_) => 0,
    }
}

/// A new pipe for a flow that holds `items` at most.
pub(crate) fn pipe(items: usize) -> (Sender, Receiver) {
    v2_flow::pipe(Limits { items, ..Limits::default() }, size)
}

#[cfg(test)]
mod tests {
    use super::{Denied, Flows, MAX_FLOWS, pipe, size};
    use crate::value::Val;

    #[test]
    fn one_ask_at_a_time_and_a_closed_flow_is_gone() {
        let flows = Flows::default();
        let (mut sender, reader) = pipe(1);
        let number = flows.insert(reader).expect("room");
        let taken = flows.take(number).ok().expect("idle");
        assert!(matches!(flows.take(number), Err(Denied::Busy)));
        assert!(flows.close(number));
        assert!(!flows.close(number), "a second close does nothing");
        assert!(matches!(flows.take(number), Err(Denied::Gone)));
        // The ask that had the reader gives it back to nothing: the pipe closes.
        flows.put_back(number, taken);
        assert!(sender.try_send(Val::Int(1)).is_err());
    }

    #[test]
    fn the_table_refuses_one_flow_too_many_and_makes_room_again() {
        let flows = Flows::default();
        let numbers: Vec<u64> = (0..MAX_FLOWS).filter_map(|_| flows.insert(pipe(1).1)).collect();
        assert_eq!(numbers.len(), MAX_FLOWS);
        assert!(flows.insert(pipe(1).1).is_none());
        assert!(flows.close(numbers[0]));
        assert!(flows.insert(pipe(1).1).is_some());
        flows.close_all();
        assert!(!flows.contains(numbers[1]));
    }

    #[test]
    fn the_size_of_an_item_is_what_it_holds() {
        assert_eq!(size(&Val::Bytes(vec![0; 10])), 10);
        assert_eq!(size(&Val::list([Val::from("ab"), Val::from(1i64)])), 34);
    }
}
