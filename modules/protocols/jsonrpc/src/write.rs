//! Writes a result or an error into one buffer.

use crate::read::Id;

/// Appends `value` as a JSON string.
pub fn text(buffer: &mut Vec<u8>, value: &str) {
    // Writing a text into a vector cannot fail.
    let _ = serde_json::to_writer(buffer, value);
}

/// The answer of a request that worked. `body` writes the JSON of `result`.
pub fn result(id: Id<'_>, body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut buffer = head(Some(id));
    buffer.extend_from_slice(b"\"result\":");
    body(&mut buffer);
    buffer.push(b'}');
    buffer
}

/// An error answer. Without an id (it could not be read) the key is left out.
/// `data` is finished JSON.
#[must_use]
pub fn error(id: Option<Id<'_>>, code: i64, message: &str, data: Option<&str>) -> Vec<u8> {
    let mut buffer = head(id);
    buffer.extend_from_slice(b"\"error\":{\"code\":");
    buffer.extend_from_slice(code.to_string().as_bytes());
    buffer.extend_from_slice(b",\"message\":");
    text(&mut buffer, message);
    if let Some(data) = data {
        buffer.extend_from_slice(b",\"data\":");
        buffer.extend_from_slice(data.as_bytes());
    }
    buffer.extend_from_slice(b"}}");
    buffer
}

fn head(id: Option<Id<'_>>) -> Vec<u8> {
    let mut buffer = Vec::with_capacity(256);
    buffer.extend_from_slice(b"{\"jsonrpc\":\"2.0\",");
    if let Some(id) = id {
        buffer.extend_from_slice(b"\"id\":");
        buffer.extend_from_slice(id.raw().as_bytes());
        buffer.push(b',');
    }
    buffer
}
