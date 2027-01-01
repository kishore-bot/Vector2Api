//! The three providers, behind one shape: build a request, read an answer, read the
//! events of a stream. A provider file knows its own API; nothing else does.

pub mod anthropic;
mod anthropic_schema;
pub mod gemini;
pub mod openai;
pub mod sse;
pub mod stream;
pub mod kind;
pub mod plan;
mod error;

use serde_json::Value;
use v2_sdk::Error;

pub use crate::error::{provider_refused, refused, unavailable};
use crate::kind::Kind;
use crate::plan::Call;

/// Where one request goes, and as whom.
#[derive(Clone, Copy)]
pub struct Endpoint<'a> {
    pub kind: Kind,
    /// The address without a last `/`.
    pub base: &'a str,
    pub key: Option<&'a str>,
    pub model: &'a str,
    /// For an OpenAI-compatible server that knows only the basic words:
    /// `max_tokens`, and no `response_format`.
    pub plain: bool,
    /// How hard the model thinks: `reasoning_effort` for such a server, `thinkingLevel`
    /// for Gemini. Sent only when set.
    pub effort: Option<&'a str>,
}

/// The largest request body sent to a provider (1.0.0 `_REQUEST_BYTES`).
const REQUEST_BYTES: usize = 512 * 1024;

/// The tokens of one call, as the provider reported them. `input` includes the
/// cached and the written tokens, as in 1.0.0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub written: u64,
}

/// A whole answer of one chat call.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    pub usage: Usage,
    pub stop: String,
}

/// One request ready to send: its path under the base address, the body, and the auth headers.
pub struct Built {
    pub path: String,
    pub body: Vec<u8>,
    pub auth: Vec<(&'static str, String)>,
}

/// One event of a stream, in the order the provider sent it.
#[derive(Clone, Debug)]
pub enum Event {
    Text(String),
    Call(Call),
    Usage(Usage),
    /// The provider's end: its stop reason. The stream is complete after this.
    Stop(String),
}

/// Writes a body as JSON, within the request limit.
pub fn body(value: &Value) -> Result<Vec<u8>, Error> {
    let bytes = serde_json::to_vec(value).map_err(|_| refused("E_VALIDATION", "the request could not be written as JSON"))?;
    if bytes.len() > REQUEST_BYTES {
        return Err(refused("E_VALIDATION", "the request is larger than 512 KiB; send less text"));
    }
    Ok(bytes)
}

/// The key header of one provider. A key is needed unless the address is a local server.
pub fn auth(route: &Endpoint<'_>, header: &'static str, value: impl FnOnce(&str) -> String) -> Result<Vec<(&'static str, String)>, Error> {
    match route.key {
        Some(key) => Ok(vec![(header, value(key))]),
        None if route.kind == Kind::OpenAi && route.base != route.kind.default_base() => Ok(Vec::new()),
        None => Err(refused("E_UNAVAILABLE", format!("{} needs its api key; check the settings", route.kind.name()))),
    }
}

/// A JSON answer of a provider. Anything else is an error, and its text is never shown.
pub fn parse_answer(bytes: &[u8]) -> Result<Value, Error> {
    serde_json::from_slice::<Value>(bytes).map_err(|_| unavailable())
}

/// The status of an answer that is not 200. Says whether the provider did nothing,
/// so the caller may retry. The provider's text is never copied into the error.
pub fn status_error(status: u16) -> (Error, bool) {
    match status {
        429 | 503 => (unavailable(), true),
        400 | 401 | 403 | 404 | 422 => (provider_refused(), false),
        _ => (unavailable(), false),
    }
}

/// The model name in a URL path: every byte that is not a letter, digit, `-`, `_`, `.` or `~` is escaped.
pub fn path_segment(model: &str) -> String {
    let mut out = String::with_capacity(model.len());
    for byte in model.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}


/// One embedding vector: finite numbers only, 1 to 4096 of them.
pub fn finite_vector(numbers: &[Value]) -> Result<Vec<f32>, Error> {
    if numbers.is_empty() || numbers.len() > 4096 {
        return Err(unavailable());
    }
    numbers
        .iter()
        .map(|number| {
            let value = number.as_f64().filter(|value| value.is_finite() && value.abs() <= 1e18).ok_or_else(unavailable)?;
            Ok(value as f32)
        })
        .collect()
}

/// The request of one chat call for the provider of `route`.
pub fn build_chat(route: &Endpoint<'_>, plan: &crate::plan::Plan, max_output: u64, stream: bool) -> Result<Built, Error> {
    match route.kind {
        Kind::OpenAi => openai::chat(route, plan, max_output, stream),
        Kind::Anthropic => anthropic::chat(route, plan, max_output, stream),
        Kind::Gemini => gemini::chat(route, plan, max_output, stream),
    }
}

/// The answer of a whole chat call.
pub fn read_chat(kind: Kind, bytes: &[u8]) -> Result<Reply, Error> {
    match kind {
        Kind::OpenAi => openai::read(bytes),
        Kind::Anthropic => anthropic::read(bytes),
        Kind::Gemini => gemini::read(bytes),
    }
}

/// The request of one embedding call. Anthropic has none.
pub fn build_embed(route: &Endpoint<'_>, texts: &[String]) -> Result<Built, Error> {
    match route.kind {
        Kind::OpenAi => openai::embed(route, texts),
        Kind::Gemini => gemini::embed(route, texts),
        Kind::Anthropic => Err(refused("E_VALIDATION", "anthropic has no embeddings; set embedding_provider")),
    }
}

/// The vectors of an embedding call, one per text, in order.
pub fn read_embed(kind: Kind, bytes: &[u8], count: usize) -> Result<Vec<Vec<f32>>, Error> {
    match kind {
        Kind::OpenAi => openai::read_embed(bytes, count),
        Kind::Gemini => gemini::read_embed(bytes, count),
        Kind::Anthropic => Err(unavailable()),
    }
}
