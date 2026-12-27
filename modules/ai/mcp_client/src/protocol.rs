//! The messages of revision 2026-07-28: requests with their `_meta` and headers,
//! and the one response of a JSON or an SSE answer.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

pub(crate) const VERSION: &str = "2026-07-28";
const META: &str = "io.modelcontextprotocol/";
/// The most events of one SSE answer.
const MOST_EVENTS: usize = 64;

/// The body of one request.
pub(crate) fn request(id: u64, method: &str, mut params: Value) -> Vec<u8> {
    params["_meta"] = json!({
        format!("{META}protocolVersion"): VERSION,
        format!("{META}clientInfo"): {"name": "Vector2API", "version": env!("CARGO_PKG_VERSION")},
        format!("{META}clientCapabilities"): {},
    });
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string().into_bytes()
}

/// A value as a header may carry it, else in the Base64 form of the specification.
pub(crate) fn header_value(text: &str) -> String {
    let plain = text.bytes().all(|b| (b' '..=b'~').contains(&b) || b == b'\t')
        && text.trim() == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    match plain {
        true => text.to_owned(),
        false => format!("=?base64?{}?=", STANDARD.encode(text)),
    }
}

/// The `result` of the response with `id`. A request of the server, another id or
/// an error is refused.
fn result_of(message: Value, id: u64) -> Result<Value, &'static str> {
    if message["jsonrpc"] != "2.0" || message.get("method").is_some() || message["id"] != id {
        return Err("the server answered with another message than the response");
    }
    if message.get("error").is_some() {
        return Err("the server answered with an error");
    }
    let Value::Object(mut members) = message else { return Err("the answer is no object") };
    let result = members.remove("result").ok_or("the answer has no result")?;
    // `input_required` would let the server ask the model or the user for more.
    if result["resultType"] != "complete" {
        return Err("the server asks for more input, which this client does not give");
    }
    Ok(result)
}

/// Reads an answer of one of the two media types.
pub(crate) fn answer(media: &str, body: &[u8], id: u64) -> Result<Value, &'static str> {
    let text = std::str::from_utf8(body).map_err(|_| "the answer is not UTF-8")?;
    let media = media.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match media.as_str() {
        "application/json" => result_of(serde_json::from_str(text).map_err(|_| "the answer is not JSON")?, id),
        "text/event-stream" => events(text, id),
        _ => Err("the answer is neither JSON nor an event stream"),
    }
}

fn events(text: &str, id: u64) -> Result<Value, &'static str> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut data = String::new();
    let mut seen = 0;
    for line in text.split('\n') {
        if let Some(part) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(part.strip_prefix(' ').unwrap_or(part));
        } else if line.is_empty() && !data.is_empty() {
            seen += 1;
            if seen > MOST_EVENTS {
                return Err("the server sent too many events");
            }
            let message: Value = serde_json::from_str(&data).map_err(|_| "an event is not JSON")?;
            data.clear();
            let note = message.get("id").is_none()
                && message["method"].as_str().is_some_and(|method| method.starts_with("notifications/"));
            if !note {
                return result_of(message, id);
            }
        }
    }
    Err("the event stream has no response")
}
