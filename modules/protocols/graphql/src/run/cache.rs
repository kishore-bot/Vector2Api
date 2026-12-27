//! Documents that are not in the folder, parsed. The key is the whole text, so a
//! document is only given to who sends the same text. It holds no variable and
//! no caller. Both its entries and its bytes have a limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::lang::{self, Document, Refusal};

const ENTRIES: usize = 256;
const BYTES: usize = 1 << 20;

#[derive(Default)]
struct Kept {
    documents: HashMap<String, Arc<Document>>,
    bytes: usize,
}

/// One for each instance, so all its documents passed the same token limit.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Kept>);

impl Cache {
    pub(crate) fn parsed(&self, text: &str, tokens: usize) -> Result<Arc<Document>, Refusal> {
        // Held only to look up and to put in, never while parsing.
        let kept = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept().documents.get(text) {
            return Ok(found.clone());
        }
        let document = Arc::new(lang::parse(text, tokens)?);
        if text.len() <= BYTES / 16 {
            let mut kept = kept();
            // Emptied when full: simple, and a client cannot make it grow.
            if kept.documents.len() >= ENTRIES || kept.bytes + text.len() > BYTES {
                *kept = Kept::default();
            }
            if kept.documents.insert(text.to_owned(), document.clone()).is_none() {
                kept.bytes += text.len();
            }
        }
        Ok(document)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).documents.len()
    }
}
