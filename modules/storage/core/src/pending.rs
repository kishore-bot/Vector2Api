//! An upload that a call is working on. It is out of the table while the call
//! runs. If the call ends early (an error, or a cancel), `Drop` removes the bytes
//! and queues the provider's abort, so a cut-short upload leaves nothing behind.

use v2_sdk::Error;

use crate::error::failed;
use crate::table::{Shared, Slot, lock};
use crate::backend::Upload;

pub struct Pending {
    slot: Option<Slot<Box<dyn Upload>>>,
    shared: Shared,
}

impl Pending {
    pub fn new(shared: Shared, slot: Slot<Box<dyn Upload>>) -> Self {
        Self { slot: Some(slot), shared }
    }

    /// The slot, to use the upload. Errors only if it was already finished.
    pub fn slot(&mut self) -> Result<&mut Slot<Box<dyn Upload>>, Error> {
        self.slot.as_mut().ok_or_else(|| failed("the upload was already finished"))
    }

    /// Aborts at the provider and ends the upload. One whose abort fails is kept
    /// and aborted later; `failed` counts the aborts that failed before.
    pub async fn abort(mut self, failed: u32) -> Result<(), Error> {
        // Cut short, `Drop` keeps the upload.
        let done = self.slot()?.body.abort().await;
        let shared = self.shared.clone();
        let slot = self.finish()?;
        if let Err(error) = &done {
            let gone = lock(&shared).abort_failed(slot.body, failed + 1, error);
            drop(gone);
        }
        done
    }

    /// Gives the slot to the caller: the call has finished with it and keeps it.
    pub fn finish(mut self) -> Result<Slot<Box<dyn Upload>>, Error> {
        self.slot.take().ok_or_else(|| failed("the upload was already finished"))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(mut slot) = self.slot.take() {
            slot.body.discard();
            lock(&self.shared).keep_discarded(slot.body);
        }
    }
}
