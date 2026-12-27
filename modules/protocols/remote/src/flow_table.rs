//! The flows that this service gives now, with the peer that reads each one.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use tokio::sync::mpsc::Sender;

struct Flow {
    peer: String,
    /// None: its last frame is on the way. The place stays taken until then.
    frames: Option<Sender<Bytes>>,
}

#[derive(Default)]
pub struct FlowTable {
    open: Mutex<HashMap<u64, Flow>>,
}

impl FlowTable {
    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Flow>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// False: the peer has `most` open flows already.
    pub fn open(&self, id: u64, peer: &str, most: usize, frames: Sender<Bytes>) -> bool {
        let mut open = self.lock();
        if open.values().filter(|one| one.peer == peer).count() >= most {
            return false;
        }
        open.insert(id, Flow { peer: peer.into(), frames: Some(frames) });
        true
    }

    pub fn sender(&self, id: u64) -> Option<Sender<Bytes>> {
        self.lock().get(&id)?.frames.clone()
    }

    /// The sender, for the last frame. Nothing follows it.
    pub fn finish(&self, id: u64) -> Option<Sender<Bytes>> {
        self.lock().get_mut(&id)?.frames.take()
    }

    /// Every flow that is still open, for the stop.
    pub fn finish_all(&self) -> Vec<Sender<Bytes>> {
        self.lock().values_mut().filter_map(|one| one.frames.take()).collect()
    }

    /// Frees the place. True: no last frame was sent.
    pub fn close(&self, id: u64) -> bool {
        self.lock().remove(&id).is_some_and(|one| one.frames.is_some())
    }
}
