//! The places for open streams in this worker. A stream holds one from its
//! opening until its work ends or its reader leaves. Only the one who opened a
//! stream can read it: that is the engine's flow.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use v2_sdk::Error;

use crate::error::busy;

/// A stream nobody reads for this long is closed, and its reservation is
/// charged as reserved (the usage is unknown).
pub(crate) const IDLE: Duration = Duration::from_secs(60);
/// Streams open at once in this worker. The engine also limits the open flows of
/// one module (256) and of one process (1,024), and closes one that no reader
/// asks for 5 minutes; a live client is not closed for silence.
pub(crate) const MAX_STREAMS: usize = 1024;

/// The open streams of this worker.
#[derive(Default)]
pub(crate) struct Streams {
    open: AtomicUsize,
}

/// One place, given back when it is dropped.
pub(crate) struct Place(Arc<Streams>);

impl Streams {
    /// Takes a place for a new stream, or refuses as busy.
    pub(crate) fn place(self: &Arc<Self>) -> Result<Place, Error> {
        if self.open.fetch_add(1, Relaxed) >= MAX_STREAMS {
            self.open.fetch_sub(1, Relaxed);
            return Err(busy());
        }
        Ok(Place(Arc::clone(self)))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Relaxed);
    }
}
