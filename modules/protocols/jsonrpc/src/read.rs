//! Reads one request or notification from a body.

use std::borrow::Cow;

use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use crate::depth;
use crate::fault::Fault;

/// The most that [`read`] takes.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub bytes: usize,
    pub depth: usize,
    /// The longest id, as raw JSON text with its quotes.
    pub id: usize,
    pub method: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { bytes: 256 * 1024, depth: 64, id: 1024, method: 128 }
    }
}

/// The id of a request: a text or a whole number. It is kept as its raw text and
/// written back as it came.
#[derive(Clone, Copy, Debug)]
pub struct Id<'a>(&'a str);

impl<'a> Id<'a> {
    #[must_use]
    pub fn raw(self) -> &'a str {
        self.0
    }

    /// An id from a raw text that [`read`] gave before, for a later answer.
    #[must_use]
    pub fn kept(raw: &'a str) -> Self {
        Self(raw)
    }
}

/// A request (with an id) or a notification (without one).
#[derive(Debug)]
pub struct Message<'a> {
    pub id: Option<Id<'a>>,
    pub method: Cow<'a, str>,
    /// The raw text of `params`, an object.
    pub params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow, default)]
    jsonrpc: Option<Cow<'a, str>>,
    #[serde(borrow, default, deserialize_with = "present")]
    id: Option<&'a RawValue>,
    #[serde(borrow, default)]
    method: Option<Cow<'a, str>>,
    #[serde(borrow, default, deserialize_with = "present")]
    params: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    result: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    error: Option<&'a RawValue>,
}

/// Keeps a `null` as present: `"id": null` is not the same as no id.
fn present<'de: 'a, 'a, D: Deserializer<'de>>(from: D) -> Result<Option<&'a RawValue>, D::Error> {
    <&'a RawValue>::deserialize(from).map(Some)
}

/// Reads one message.
///
/// # Errors
/// The body is over a limit, is not JSON, is a batch, or is not a request or a
/// notification. A key that is written twice is refused too.
pub fn read<'a>(body: &'a [u8], limits: &Limits) -> Result<Message<'a>, Fault> {
    if body.len() > limits.bytes {
        return Err(Fault::TooLarge);
    }
    if !depth::within(body, limits.depth) {
        return Err(Fault::TooDeep);
    }
    let text = std::str::from_utf8(body).map_err(|_| Fault::Parse)?;
    match text.trim_start().as_bytes().first() {
        Some(b'{') => {}
        // Any other JSON is well formed but no message.
        _ => {
            serde_json::from_str::<&RawValue>(text).map_err(|_| Fault::Parse)?;
            return Err(match text.trim_start().starts_with('[') {
                true => Fault::Batch,
                false => Fault::Invalid("Send a JSON-RPC 2.0 request object."),
            });
        }
    }
    let envelope: Envelope<'a> = serde_json::from_str(text).map_err(|error| match error.classify() {
        serde_json::error::Category::Data => Fault::Invalid("Send a JSON-RPC 2.0 request, each key once."),
        _ => Fault::Parse,
    })?;
    check(envelope, limits)
}

fn check<'a>(envelope: Envelope<'a>, limits: &Limits) -> Result<Message<'a>, Fault> {
    if envelope.jsonrpc.as_deref() != Some("2.0") {
        return Err(Fault::Invalid("Send \"jsonrpc\": \"2.0\"."));
    }
    if envelope.result.is_some() || envelope.error.is_some() {
        return Err(Fault::Invalid("Send a request or a notification, not a response."));
    }
    let method = match envelope.method {
        Some(method) if !method.is_empty() && method.len() <= limits.method => method,
        _ => return Err(Fault::Invalid("Send a method name.")),
    };
    let id = match envelope.id {
        None => None,
        Some(raw) if is_id(raw.get()) && raw.get().len() <= limits.id => Some(Id(raw.get())),
        Some(_) => return Err(Fault::Invalid("The id is a text or a whole number.")),
    };
    if envelope.params.is_some_and(|params| !params.get().starts_with('{')) {
        return Err(Fault::Invalid("Send params as an object."));
    }
    Ok(Message { id, method, params: envelope.params })
}

/// A text, or a whole number: no `null`, no fraction and no exponent. The parser
/// has checked that it is valid JSON.
fn is_id(raw: &str) -> bool {
    raw.starts_with('"')
        || raw
            .strip_prefix('-')
            .unwrap_or(raw)
            .bytes()
            .all(|byte| byte.is_ascii_digit())
}
