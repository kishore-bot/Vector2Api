//! The error a module returns: a status, a code for the caller and a message.

use std::any::Any;

use v2_abi::{Answer, FAILED, PANICKED, REFUSED};
#[cfg(feature = "async")]
use v2_abi::{CANCELLED, Value};

use crate::arena::Arena;
use crate::value::Val;

/// A call that did not succeed. The answer carries `[code, message]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    status: u32,
    code: String,
    message: String,
}

impl Error {
    /// What the caller sent is wrong. The message may be shown to the client.
    /// Say what to change in the message, for example "must be a whole number".
    pub fn refused(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::with(REFUSED, code, message)
    }

    /// The call failed, and the caller can do nothing about it.
    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::with(FAILED, code, message)
    }

    pub(crate) fn with(status: u32, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { status, code: code.into(), message: message.into() }
    }

    /// A panic inside the module. The text of the panic is kept for the log.
    pub(crate) fn panicked(payload: &(dyn Any + Send)) -> Self {
        let text = if let Some(text) = payload.downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "no text was given".to_owned()
        };
        Self::with(PANICKED, "panic", format!("the module panicked: {text}"))
    }

    #[cfg(feature = "async")]
    pub(crate) fn cancelled() -> Self {
        Self::with(CANCELLED, "cancelled", "the call was cancelled")
    }

    #[must_use]
    pub fn status(&self) -> u32 {
        self.status
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The answer for the engine. It is one block with the two texts in it.
    pub(crate) fn into_answer(self) -> Answer {
        let status = self.status;
        let value = Val::List(vec![Val::Text(self.code), Val::Text(self.message)]);
        match Arena::new(&value) {
            Ok(arena) => arena.into_answer(status),
            // Only a text longer than four gigabytes gets here. An answer with
            // no cells still carries the status, which is what matters.
            Err(_) => crate::answer::empty(status),
        }
    }

    /// Reads the error that another module answered with.
    #[cfg(feature = "async")]
    pub(crate) fn from_answer(answer: &Answer) -> Self {
        let (code, message) = match answer.cell() {
            Value::List(items) => (text_at(items.first()), text_at(items.get(1))),
            _ => (String::from("failed"), String::from("the other module gave no reason")),
        };
        Self::with(answer.status, code, message)
    }
}

#[cfg(feature = "async")]
fn text_at(cell: Option<&v2_abi::Cell<'_>>) -> String {
    match cell.map(v2_abi::Cell::get) {
        Some(Value::Text(text)) => text.to_owned(),
        _ => String::from("the other module gave no text"),
    }
}
