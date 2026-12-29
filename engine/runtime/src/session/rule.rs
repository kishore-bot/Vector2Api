//! What a session route takes, and who may open it.

use std::sync::Arc;

use bytes::Bytes;
use http::HeaderMap;
use http::header::SEC_WEBSOCKET_PROTOCOL;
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
    /// Messages as they are, for a module: text, binary or both.
    Raw { text: bool, binary: bool },
}

#[derive(Debug)]
pub enum Incoming {
    Data(Data),
    Bytes(Bytes),
    /// A text message as it is (`Raw`). It is UTF-8.
    Text(Bytes),
}

/// The client offers none of the protocols that the handler knows.
#[derive(Debug, PartialEq, Eq)]
pub struct NoProtocol;

/// The first protocol in `Sec-WebSocket-Protocol` that is one of `known`. None
/// when `known` is empty: the header is then ignored.
///
/// # Errors
/// `known` is not empty and the client offers none of them.
pub fn choose_protocol<'a>(known: &'a [String], headers: &HeaderMap) -> Result<Option<&'a str>, NoProtocol> {
    if known.is_empty() {
        return Ok(None);
    }
    headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .find_map(|offered| known.iter().find(|one| one.as_str() == offered.trim()))
        .map(|one| Some(one.as_str()))
        .ok_or(NoProtocol)
}

pub struct SessionRule {
    pub input: SessionInput,
    /// The websites that may open the session from a browser.
    pub origins: Arc<Origins>,
    /// The `Sec-WebSocket-Protocol` names that the handler knows. Not empty: the
    /// client must offer one of them.
    pub protocols: Vec<String>,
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
            (SessionInput::Bytes | SessionInput::Raw { binary: true, .. }, false) => {
                Ok(Incoming::Bytes(message))
            }
            (SessionInput::Raw { text: true, .. }, true) => Ok(Incoming::Text(message)),
            (SessionInput::Raw { .. }, true) => Err("send binary messages".into()),
            (SessionInput::Raw { .. }, false) => Err("send text messages".into()),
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
