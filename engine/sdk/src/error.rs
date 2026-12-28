//! The error a module returns: a status, a code for the caller and a message.

use std::any::Any;

use v2_abi::{Answer, FAILED, PANICKED, REFUSED};
#[cfg(feature = "async")]
use v2_abi::{CANCELLED, Value};

use crate::arena::Arena;
use crate::value::Val;

/// A call that did not succeed. The answer carries `[code, message]`, and as a
/// third item the fields it names, if any: `[field, rule, field, rule]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    status: u32,
    code: String,
    message: String,
    fields: Vec<(String, String)>,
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
        Self { status, code: code.into(), message: message.into(), fields: Vec::new() }
    }

    /// The same error with the fields of the input that it is about, each with a
    /// short rule name. The client gets them as `fields`.
    #[must_use]
    pub fn with_fields(mut self, fields: Vec<(String, String)>) -> Self {
        self.fields = fields;
        self
    }

    /// The same error with another code.
    #[must_use]
    pub fn recoded(mut self, code: impl Into<String>) -> Self {
        self.code = code.into();
        self
    }

    #[must_use]
    pub fn fields(&self) -> &[(String, String)] {
        &self.fields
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
        let mut items = vec![Val::Text(self.code), Val::Text(self.message)];
        if !self.fields.is_empty() {
            let pairs = self.fields.into_iter().flat_map(|(field, rule)| [Val::Text(field), Val::Text(rule)]);
            items.push(Val::List(pairs.collect()));
        }
        let value = Val::List(items);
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
        let (code, message, fields) = match answer.cell() {
            Value::List(items) => (text_at(items.first()), text_at(items.get(1)), fields_at(items.get(2))),
            _ => (String::from("failed"), String::from("the other module gave no reason"), Vec::new()),
        };
        Self::with(answer.status, code, message).with_fields(fields)
    }
}

#[cfg(feature = "async")]
fn text_at(cell: Option<&v2_abi::Cell<'_>>) -> String {
    match cell.map(v2_abi::Cell::get) {
        Some(Value::Text(text)) => text.to_owned(),
        _ => String::from("the other module gave no text"),
    }
}

#[cfg(feature = "async")]
fn fields_at(cell: Option<&v2_abi::Cell<'_>>) -> Vec<(String, String)> {
    let Some(Value::List(items)) = cell.map(v2_abi::Cell::get) else {
        return Vec::new();
    };
    let mut texts = items.iter().map(|item| text_at(Some(item)));
    std::iter::from_fn(|| Some((texts.next()?, texts.next()?))).collect()
}
