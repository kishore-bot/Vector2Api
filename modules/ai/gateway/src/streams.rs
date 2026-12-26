//! The table of open streams of this worker. A stream belongs to the tenant and user
//! that opened it. One nobody reads for 60 seconds is closed by a timer, and its
//! reservation is charged as reserved (the usage is unknown).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::cells::Asker;
use crate::error::busy;
use crate::stream_run::Open;
use v2_sdk::Error;

/// A stream nobody asks for this long is closed.
pub(crate) const IDLE: Duration = Duration::from_secs(60);
/// Streams open at once in this worker.
const MAX_STREAMS: usize = 1024;

/// One open stream. `state` is `None` while a `next` is reading it.
pub(crate) struct Slot {
    pub(crate) owner: Option<Asker>,
    pub(crate) last: Instant,
    pub(crate) state: Option<Open>,
}

#[derive(Default)]
struct Table {
    next: u64,
    slots: HashMap<u64, Slot>,
}

/// The streams of this worker.
#[derive(Default)]
pub(crate) struct Streams {
    table: Mutex<Table>,
}

impl Streams {
    fn lock(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes room for a new stream, or refuses as busy.
    pub(crate) fn reserve_place(&self) -> Result<(), Error> {
        if self.lock().slots.len() >= MAX_STREAMS { Err(busy()) } else { Ok(()) }
    }

    /// Stores an open stream and returns its number.
    pub(crate) fn insert(&self, owner: Option<Asker>, open: Open) -> Result<u64, Error> {
        let mut table = self.lock();
        if table.slots.len() >= MAX_STREAMS {
            return Err(busy());
        }
        table.next = table.next.wrapping_add(1);
        let id = table.next;
        table.slots.insert(id, Slot { owner, last: Instant::now(), state: Some(open) });
        Ok(id)
    }

    /// Takes the state out for one `next`. `None` when the stream does not exist, or
    /// another `next` is reading it. The owner must match.
    pub(crate) fn take(&self, id: u64, owner: Option<&Asker>) -> Result<Open, Error> {
        let mut table = self.lock();
        let slot = table.slots.get_mut(&id).ok_or_else(|| crate::error::not_found("stream not found"))?;
        if slot.owner.as_ref() != owner {
            return Err(crate::error::not_found("stream not found"));
        }
        let open = slot.state.take().ok_or_else(|| Error::refused("E_CONFLICT", "the stream is being read by another call"))?;
        Ok(open)
    }

    /// Gives the state back after a piece, and restarts the idle time.
    pub(crate) fn put_back(&self, id: u64, open: Open) {
        if let Some(slot) = self.lock().slots.get_mut(&id) {
            slot.last = Instant::now();
            slot.state = Some(open);
        }
    }

    /// Removes a stream. Its state is dropped here, which charges what was reserved.
    pub(crate) fn remove(&self, id: u64) -> Option<Open> {
        self.lock().slots.remove(&id).and_then(|slot| slot.state)
    }

    /// Closes a stream the caller asked to close.
    pub(crate) fn close(&self, id: u64, owner: Option<&Asker>) -> Result<(), Error> {
        let mut table = self.lock();
        let slot = table.slots.get(&id).ok_or_else(|| crate::error::not_found("stream not found"))?;
        if slot.owner.as_ref() != owner {
            return Err(crate::error::not_found("stream not found"));
        }
        if slot.state.is_none() {
            return Err(Error::refused("E_CONFLICT", "the stream is being read by another call"));
        }
        let removed = table.slots.remove(&id);
        drop(table);
        drop(removed);
        Ok(())
    }

    /// The idle state of a stream: when it was last used, and whether it is being read now.
    fn idle_state(&self, id: u64) -> Option<(Instant, bool)> {
        self.lock().slots.get(&id).map(|slot| (slot.last, slot.state.is_none()))
    }

    /// Closes the stream if nobody asked for it in time. A busy stream is looked at again later.
    fn expire(&self, id: u64) -> bool {
        let mut table = self.lock();
        let Some(slot) = table.slots.get(&id) else { return false };
        if slot.state.is_none() {
            return false;
        }
        let removed = table.slots.remove(&id);
        drop(table);
        drop(removed);
        true
    }
}

/// Watches one stream until it is closed, read to its end, or idle for 60 seconds.
pub(crate) fn watch(streams: Arc<Streams>, id: u64) {
    tokio::task::spawn_local(async move {
        while let Some((last, busy_now)) = streams.idle_state(id) {
            let due = last + IDLE;
            if Instant::now() >= due && !busy_now {
                streams.expire(id);
                break;
            }
            let next = if busy_now { Instant::now() + Duration::from_millis(100) } else { due };
            tokio::time::sleep_until(next).await;
        }
    });
}
