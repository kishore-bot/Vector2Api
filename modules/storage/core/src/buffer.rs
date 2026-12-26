//! The part buffers of cloud uploads, and the one limit for their memory. All
//! uploads of a module share a `Budget`: a byte is reserved before it is held and
//! given back when its part is sent. A full budget makes the upload wait a short
//! time, then fail with `E_UNAVAILABLE`.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use v2_sdk::Error;

use crate::error::no_memory;
use crate::limits::PART;

/// Permits count units of this many bytes.
const UNIT: usize = 1024;
/// A buffer grows in multiples of this.
const STEP: usize = 64 * 1024;
/// How long an upload waits for memory that others hold.
const WAIT: Duration = Duration::from_secs(5);

/// The memory that the part buffers of one module may hold together.
#[derive(Clone)]
pub struct Budget(Arc<Semaphore>);

impl Budget {
    pub fn new(bytes: u64) -> Self {
        let units = usize::try_from(bytes / UNIT as u64).unwrap_or(usize::MAX);
        Self(Arc::new(Semaphore::new(units.min(Semaphore::MAX_PERMITS))))
    }

    /// An empty buffer for one upload.
    pub fn buffer(&self) -> PartBuffer {
        PartBuffer { budget: self.clone(), whole: None, buf: Vec::new(), held: None }
    }
}

/// The bytes of one part. Keep it until the part is sent: its memory stays reserved.
pub struct Part {
    pub bytes: Bytes,
    /// Given back to the budget when the part is dropped.
    pub held: Option<OwnedSemaphorePermit>,
}

/// Collects the writes of one upload into parts of `PART` bytes. A first write that
/// is small, and a large one, are passed on without a copy.
pub struct PartBuffer {
    budget: Budget,
    /// A first small write, kept as it came. `buf` is empty while this is set.
    whole: Option<Bytes>,
    buf: Vec<u8>,
    held: Option<OwnedSemaphorePermit>,
}

impl PartBuffer {
    pub fn len(&self) -> usize {
        self.whole.as_ref().map_or(self.buf.len(), Bytes::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops the bytes and gives their memory back.
    pub fn clear(&mut self) {
        self.whole = None;
        self.buf = Vec::new();
        self.held = None;
    }

    /// Reserves memory until this buffer holds permits for `bytes`.
    async fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        let want = bytes.div_ceil(UNIT);
        let have = self.held.as_ref().map_or(0, OwnedSemaphorePermit::num_permits);
        if want <= have {
            return Ok(());
        }
        let more = u32::try_from(want - have).map_err(|_| no_memory())?;
        let free = Arc::clone(&self.budget.0);
        let permit = match tokio::time::timeout(WAIT, free.acquire_many_owned(more)).await {
            Ok(Ok(permit)) => permit,
            _ => return Err(no_memory()),
        };
        match &mut self.held {
            Some(held) => held.merge(permit),
            None => self.held = Some(permit),
        }
        Ok(())
    }

    /// Keeps a first small write without copying it. `false` when `data` must go
    /// through `fill`. Call it with the data as the caller gave it.
    pub async fn adopt(&mut self, data: &Bytes) -> Result<bool, Error> {
        if !self.is_empty() || data.is_empty() || data.len() >= PART {
            return Ok(false);
        }
        self.charge(data.len()).await?;
        self.whole = Some(data.clone());
        Ok(true)
    }

    /// Takes bytes from `data` until a part is full. Call it until it gives `None`,
    /// and send each part before the next call.
    pub async fn fill(&mut self, data: &mut Bytes) -> Result<Option<Part>, Error> {
        if data.is_empty() {
            return Ok(None);
        }
        if self.is_empty() && data.len() >= PART {
            // Straight from the caller's memory: nothing new is held.
            return Ok(Some(Part { bytes: data.split_to(PART), held: None }));
        }
        let take = (PART - self.len()).min(data.len());
        let need = self.len() + take;
        if need > self.buf.capacity() {
            let size = need.max(self.buf.capacity() * 2).next_multiple_of(STEP).min(PART);
            self.charge(size).await?;
            self.buf.reserve_exact(size - self.buf.len());
        }
        if let Some(first) = self.whole.take() {
            self.buf.extend_from_slice(&first);
        }
        self.buf.extend_from_slice(&data.split_to(take));
        Ok((self.buf.len() >= PART).then(|| self.take()))
    }

    /// What is left, as the last part. It may be empty.
    pub fn take(&mut self) -> Part {
        let bytes = match self.whole.take() {
            Some(first) => first,
            None => Bytes::from(std::mem::take(&mut self.buf)),
        };
        Part { bytes, held: self.held.take() }
    }
}
