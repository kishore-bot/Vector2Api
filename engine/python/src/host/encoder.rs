//! Compression by a module: `web.encode/1` answers on the calling thread, and
//! `web.encode_later/1` on a thread of the module. Both take
//! `[coding, level, body]` and give bytes.

use std::sync::{Arc, Weak};

use bytes::Bytes;
use pyo3::PyResult;
use v2_abi::Cell;
use v2_loader::{Set, into_result};
use v2_runtime::{Coding, Encoded, Encoder};

use super::modules;

/// The service that says a module in use compresses.
pub(super) const SERVICE: &str = "web.encode/1";
const LATER: &str = "web.encode_later/1";
/// Larger bodies are compressed off the network thread, which must not wait.
const INLINE: usize = 32 * 1024;

/// Speed counts more than the last bytes of an answer that is made per request.
fn level(coding: Coding) -> i64 {
    match coding {
        Coding::Zstd => 3,
        Coding::Br => 4,
        Coding::Gzip => 6,
    }
}

pub(super) struct ModuleEncoder {
    /// Weak, so the app never keeps a module open after the stop.
    set: Weak<Set>,
    now: u32,
    later: u32,
}

impl ModuleEncoder {
    pub fn new(set: &Arc<Set>) -> PyResult<Self> {
        Ok(Self {
            set: Arc::downgrade(set),
            now: modules::target(set, SERVICE, "")?,
            later: modules::target(set, LATER, "")?,
        })
    }
}

/// A module that is busy or fails leaves the answer as it is.
impl Encoder for ModuleEncoder {
    fn encode(&self, coding: Coding, body: &Bytes) -> Encoded {
        let (Some(set), Ok(data)) = (self.set.upgrade(), Cell::bytes(body)) else {
            return Encoded::Now(None);
        };
        let Ok(name) = Cell::text(coding.name()) else {
            return Encoded::Now(None);
        };
        let items = [name, Cell::int(level(coding)), data];
        let Ok(args) = Cell::list(&items) else {
            return Encoded::Now(None);
        };
        if body.len() > INLINE {
            // The module copies what it keeps, so the cells end here.
            let call = set.call_bytes(self.later, &args);
            return Encoded::Later(Box::pin(async move { call.await.ok() }));
        }
        let answer = set.call_now(self.now, &args).ok();
        let answer = answer.and_then(|answer| into_result(answer).ok());
        // The bytes stay where the module put them.
        Encoded::Now(
            answer
                .filter(|answer| answer.shape() == v2_abi::shape::BYTES)
                .map(Bytes::from_owner),
        )
    }
}
