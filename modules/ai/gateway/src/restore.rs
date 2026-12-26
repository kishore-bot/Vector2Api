//! Puts the hidden values back into the arguments of a tool call, so that a tool
//! runs with what the user wrote and a person approves what will happen.
//!
//! Only the string values are written again, each as JSON. Keys, numbers, order
//! and spacing stay as the model wrote them.
//!
//! Over the calls of one run: a placeholder is the HMAC of tenant, kind and
//! value, so it means the same value in every call. Every message, replayed
//! argument and tool result that the model sees is redacted in the same call,
//! so each placeholder in them is known when its answer is restored.

use serde_json::Value;

/// `None`: the text is not JSON, or `restore` changed no string value.
pub(crate) fn in_strings(json: &str, restore: impl Fn(&str) -> String) -> Option<String> {
    serde_json::from_str::<Value>(json).ok()?;
    let bytes = json.as_bytes();
    let (mut out, mut copied, mut at) = (String::new(), 0, 0);
    while at < bytes.len() {
        if bytes[at] != b'"' {
            at += 1;
            continue;
        }
        // The text is JSON, so the string has its end, and `\` has its second byte.
        let start = at;
        at += 1;
        while bytes[at] != b'"' {
            at += if bytes[at] == b'\\' { 2 } else { 1 };
        }
        at += 1;
        if json[at..].trim_start().starts_with(':') {
            continue;
        }
        let text: String = serde_json::from_str(&json[start..at]).ok()?;
        let restored = restore(&text);
        if restored != text {
            out.push_str(&json[copied..start]);
            out.push_str(&serde_json::to_string(&restored).ok()?);
            copied = at;
        }
    }
    (copied > 0).then(|| {
        out.push_str(&json[copied..]);
        out
    })
}
