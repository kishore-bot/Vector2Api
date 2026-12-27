//! What a session route takes, and who may open it.

use std::sync::Arc;

use bytes::Bytes;
use v2_schema::{Data, Problem, Type, parse_json};
use v2_security::Origins;

/// The most bytes of the reason of a close frame.
const MAX_REASON: usize = 123;

/// What the client sends.
#[derive(Debug, Clone)]
pub enum SessionInput {
    /// Binary messages, as they are.
    Bytes,
    /// JSON text messages of this type.
    Json(Type),
}

#[derive(Debug)]
pub enum Incoming {
    Data(Data),
    Bytes(Bytes),
}

pub struct SessionRule {
    pub input: SessionInput,
    /// The websites that may open the session from a browser.
    pub origins: Arc<Origins>,
}

impl std::fmt::Debug for SessionRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRule").field("input", &self.input).finish_non_exhaustive()
    }
}

impl SessionRule {
    /// Checks one message. `text` says whether it was a text frame.
    ///
    /// # Errors
    /// The message does not fit. The text is the reason for the close frame.
    pub fn read(&self, message: Bytes, text: bool) -> Result<Incoming, String> {
        match (&self.input, text) {
            (SessionInput::Bytes, false) => Ok(Incoming::Bytes(message)),
            (SessionInput::Json(ty), true) => {
                parse_json(ty, &message).map(Incoming::Data).map_err(|problems| reason(&problems))
            }
            (SessionInput::Bytes, true) => Err("send binary messages".into()),
            (SessionInput::Json(_), false) => Err("send JSON text messages".into()),
        }
    }
}

/// The first problem, with the field that it is about.
fn reason(problems: &[Problem]) -> String {
    let mut text = match problems.first() {
        Some(problem) if problem.field.is_empty() => format!("message: {}", problem.message),
        Some(problem) => format!("{}: {}", problem.field, problem.message),
        None => "the message does not fit".into(),
    };
    if text.len() > MAX_REASON {
        let mut end = MAX_REASON;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}
