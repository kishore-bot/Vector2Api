//! The uploads that are open, with their owners, their limits and their idle
//! times, and the count of the open reads. One lock guards the table; it is never held across an await
//! or a disk job, and nothing that can wait is dropped while it is held.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

// Tokio's clock, so that the idle limits can be tested with a paused clock.
use tokio::time::Instant;
use v2_sdk::Error;

use crate::backend::Upload;
use crate::error::{busy, failed, no_handle};
use crate::limits::{
    MAX_ABORTS, MAX_LINK_STREAMS_PER_TENANT, MAX_STREAMS, MAX_STREAMS_PER_TENANT, MAX_UPLOADS, MAX_UPLOADS_PER_TENANT, SWEEP_SECONDS,
    UPLOAD_IDLE_SECONDS,
};
use crate::owner::Owner;

pub type Shared = Arc<Mutex<Table>>;

/// A new, empty table for one entry.
pub fn shared() -> Shared {
    Arc::new(Mutex::new(Table::default()))
}

/// The lock of a table. A poisoned lock still holds a consistent table: every
/// change is a single insert or remove.
pub fn lock(shared: &Shared) -> MutexGuard<'_, Table> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One open upload: who owns it, what it is for, and its state.
pub struct Slot<T> {
    pub owner: Owner,
    pub entry: String,
    pub body: T,
    /// Bytes written so far, for an upload's size limit.
    pub written: u64,
    pub last: Instant,
}

impl<T> Slot<T> {
    pub fn new(owner: Owner, entry: &str, body: T) -> Self {
        Self { owner, entry: entry.to_owned(), body, written: 0, last: Instant::now() }
    }
}

#[derive(Default)]
pub struct Table {
    uploads: HashMap<i64, Slot<Box<dyn Upload>>>,
    /// The open reads, and those of each tenant folder.
    streams: usize,
    tenant_streams: HashMap<String, usize>,
    /// Uploads that a cut-short call left behind, or whose abort failed. A sweep
    /// aborts them.
    discarded: Vec<Left>,
    /// Where a line for the operator goes. None without a host.
    warn: Option<Warn>,
}

pub type Warn = Arc<dyn Fn(&str) + Send + Sync>;

/// An upload that waits for its abort.
pub struct Left {
    pub body: Box<dyn Upload>,
    /// The aborts that failed.
    pub failed: u32,
    after: Instant,
}

/// How many of `owners` belong to the tenant folder `folder`. A read link has no
/// tenant, so it is counted only in the total.
fn per_tenant<'a>(owners: impl Iterator<Item = &'a Owner>, folder: Option<&str>) -> usize {
    match folder {
        Some(wanted) => owners.filter(|owner| owner.folder() == Some(wanted)).count(),
        None => 0,
    }
}

/// A number that no open upload has: random, positive, never zero.
fn fresh(taken: impl Fn(i64) -> bool) -> Result<i64, Error> {
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| failed("the system has no random numbers"))?;
        let number = i64::from_le_bytes(bytes) & i64::MAX;
        if number != 0 && !taken(number) {
            return Ok(number);
        }
    }
}

impl Table {
    /// Refuses when the caller would have too many uploads open.
    pub fn room_for_upload(&self, owner: &Owner) -> Result<(), Error> {
        let tenant = per_tenant(self.uploads.values().map(|slot| &slot.owner), owner.folder());
        if self.uploads.len() >= MAX_UPLOADS || tenant >= MAX_UPLOADS_PER_TENANT {
            return Err(busy());
        }
        Ok(())
    }

    /// Stores a new upload and returns its number. A slot that does not fit is
    /// handed back, so the caller discards the upload.
    pub fn insert_upload(&mut self, slot: Slot<Box<dyn Upload>>) -> Result<i64, Slot<Box<dyn Upload>>> {
        if self.room_for_upload(&slot.owner).is_err() {
            return Err(slot);
        }
        let Ok(id) = fresh(|id| self.uploads.contains_key(&id)) else {
            return Err(slot);
        };
        self.uploads.insert(id, slot);
        Ok(id)
    }

    /// Takes an upload out of the table for one call. Only its owner and entry may.
    pub fn take_upload(&mut self, id: i64, who: &Option<crate::asker::Asker>, entry: &str) -> Result<Slot<Box<dyn Upload>>, Error> {
        match self.uploads.get(&id) {
            Some(slot) if slot.owner.admits(who) && slot.entry == entry => {}
            _ => return Err(no_handle()),
        }
        self.uploads.remove(&id).ok_or_else(no_handle)
    }

    pub fn put_upload(&mut self, id: i64, slot: Slot<Box<dyn Upload>>) {
        self.uploads.insert(id, slot);
    }

    /// Counts one more open read of `folder`, or refuses.
    pub fn take_stream_seat(&mut self, folder: Option<&str>) -> Result<(), Error> {
        self.take_seat(folder, MAX_STREAMS_PER_TENANT)
    }

    /// Counts one more read through a link, apart from the reads of the tenant
    /// itself. `links` names the count: no folder has a `:`.
    pub fn take_link_seat(&mut self, links: &str) -> Result<(), Error> {
        self.take_seat(Some(links), MAX_LINK_STREAMS_PER_TENANT)
    }

    fn take_seat(&mut self, folder: Option<&str>, most: usize) -> Result<(), Error> {
        let of_tenant = folder.and_then(|folder| self.tenant_streams.get(folder)).copied().unwrap_or(0);
        if self.streams >= MAX_STREAMS || of_tenant >= most {
            return Err(busy());
        }
        self.streams += 1;
        if let Some(folder) = folder {
            *self.tenant_streams.entry(folder.to_owned()).or_default() += 1;
        }
        Ok(())
    }

    pub fn free_stream_seat(&mut self, folder: Option<&str>) {
        self.streams = self.streams.saturating_sub(1);
        let Some(folder) = folder else { return };
        if let Some(count) = self.tenant_streams.get_mut(folder) {
            *count -= 1;
            if *count == 0 {
                self.tenant_streams.remove(folder);
            }
        }
    }

    /// Keeps an upload that a cut-short call must not finish. Its abort runs at the next sweep.
    pub fn keep_discarded(&mut self, upload: Box<dyn Upload>) {
        self.discarded.push(Left { body: upload, failed: 0, after: Instant::now() });
    }

    pub fn warn_with(&mut self, warn: Warn) {
        self.warn = Some(warn);
    }

    pub fn warn(&self) -> Option<Warn> {
        self.warn.clone()
    }

    /// Keeps an upload whose abort failed, `failed` times by now, to try again
    /// later. Gives it back when it is given up: the caller drops it.
    pub fn abort_failed(&mut self, body: Box<dyn Upload>, failed: u32, error: &Error) -> Option<Box<dyn Upload>> {
        let again = failed < MAX_ABORTS && self.discarded.len() < MAX_UPLOADS;
        if let Some(warn) = &self.warn {
            let next = match again {
                true => "it is tried again",
                false => "it is given up: its parts may stay at the provider and cost money. Give the bucket a rule that removes unfinished uploads",
            };
            warn(&format!("an upload could not be cancelled at the storage provider ({failed} of {MAX_ABORTS}): {}; {next}", error.message()));
        }
        if !again {
            return Some(body);
        }
        let after = Instant::now() + Duration::from_secs(SWEEP_SECONDS) * failed;
        self.discarded.push(Left { body, failed, after });
        None
    }

    /// Takes every upload that is open or left behind, when the module stops.
    pub fn drain_uploads(&mut self) -> Vec<Box<dyn Upload>> {
        let mut all: Vec<Box<dyn Upload>> = self.uploads.drain().map(|(_, slot)| slot.body).collect();
        all.extend(self.discarded.drain(..).map(|left| left.body));
        all
    }

    /// Removes what has gone idle, and returns the uploads whose abort must run.
    pub fn sweep(&mut self, now: Instant) -> Vec<(Box<dyn Upload>, u32)> {
        let upload_idle = Duration::from_secs(UPLOAD_IDLE_SECONDS);
        let stale: Vec<i64> = self
            .uploads
            .iter()
            .filter(|(_, slot)| now.duration_since(slot.last) >= upload_idle)
            .map(|(id, _)| *id)
            .collect();
        let mut aborting: Vec<(Box<dyn Upload>, u32)> = stale
            .into_iter()
            .filter_map(|id| self.uploads.remove(&id).map(|slot| (slot.body, 0)))
            .collect();
        let (due, later): (Vec<Left>, Vec<Left>) = std::mem::take(&mut self.discarded).into_iter().partition(|left| left.after <= now);
        self.discarded = later;
        aborting.extend(due.into_iter().map(|left| (left.body, left.failed)));
        aborting
    }
}

#[cfg(test)]
mod seat_tests {
    use super::*;

    #[test]
    fn open_reads_are_counted_in_total_and_for_each_tenant() {
        let mut table = Table::default();
        for _ in 0..MAX_STREAMS_PER_TENANT {
            table.take_stream_seat(Some("a")).expect("room");
        }
        assert!(table.take_stream_seat(Some("a")).is_err(), "the tenant is full");
        table.take_stream_seat(Some("b")).expect("another tenant");
        table.free_stream_seat(Some("a"));
        table.take_stream_seat(Some("a")).expect("the seat came back");
        while table.streams < MAX_STREAMS {
            table.take_stream_seat(None).expect("room in total");
        }
        assert!(table.take_stream_seat(None).is_err(), "all are taken");
    }
}
