//! Spans that wait for the collector, in a queue of a fixed size.

use std::collections::VecDeque;

/// Every span that does not fit is dropped and counted.
pub(crate) struct Queue {
    spans: VecDeque<Vec<u8>>,
    most: usize,
    pub(crate) dropped: u64,
}

impl Queue {
    pub(crate) fn new(most: usize) -> Self {
        Self { spans: VecDeque::new(), most, dropped: 0 }
    }

    pub(crate) fn len(&self) -> usize {
        self.spans.len()
    }

    /// Adds at the end. A full queue keeps what it has.
    pub(crate) fn push(&mut self, span: Vec<u8>) {
        if self.spans.len() < self.most {
            self.spans.push_back(span);
        } else {
            self.dropped += 1;
        }
    }

    pub(crate) fn take(&mut self, count: usize) -> Vec<Vec<u8>> {
        self.spans.drain(..count.min(self.spans.len())).collect()
    }

    /// Puts a batch that could not be sent back in front, as far as it fits.
    pub(crate) fn back(&mut self, batch: Vec<Vec<u8>>) {
        for span in batch.into_iter().rev() {
            if self.spans.len() < self.most {
                self.spans.push_front(span);
            } else {
                self.dropped += 1;
            }
        }
    }
}
