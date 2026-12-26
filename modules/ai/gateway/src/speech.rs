//! What a provider has said in a stream and the reader has not got yet: the
//! text goes through redaction on its way out, and the usage and the stop
//! reason are kept for the books.

use std::collections::VecDeque;

use crate::provider::{Event, Usage};
use crate::redact::{Redaction, Restorer};

#[derive(Default)]
pub(crate) struct Speech {
    pub(crate) queue: VecDeque<Event>,
    redaction: Option<Redaction>,
    restorer: Restorer,
    pub(crate) usage: Usage,
    pub(crate) stop: Option<String>,
}

impl Speech {
    pub(crate) fn new(redaction: Option<Redaction>) -> Self {
        Self { redaction, ..Self::default() }
    }

    /// The next text for the reader. `None`: the events so far hold no more.
    pub(crate) fn next(&mut self) -> Option<String> {
        while let Some(event) = self.queue.pop_front() {
            match event {
                Event::Text(text) => {
                    let piece = match &self.redaction {
                        Some(redaction) => self.restorer.push(redaction, &text),
                        None => text,
                    };
                    if !piece.is_empty() {
                        return Some(piece);
                    }
                }
                // A stream gives text only; tool calls come with `ai.chat/1`.
                Event::Call(call) => drop(call),
                Event::Usage(usage) => self.usage = usage,
                Event::Stop(reason) => self.stop = Some(reason),
            }
        }
        None
    }

    /// The text that was held back, at the end of the stream. It may be empty.
    pub(crate) fn tail(&mut self) -> String {
        match &self.redaction {
            Some(redaction) => self.restorer.end(redaction),
            None => String::new(),
        }
    }
}
