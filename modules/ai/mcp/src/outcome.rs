//! The answer of a route as the result of a tool. An error of the route is a
//! result with `isError`, so the model can read it and try again. A text of the
//! server's own failures never reaches the client.

use serde_json::value::RawValue;
use v2_jsonrpc::{Id, text};

use crate::http::Web;
use crate::protocol::{Era, Pending, complete, unknown_tool};

/// The most bytes of the error body of a route that go to the agent.
const MAX_ERROR: usize = 4096;

/// The result for the status and the body that the route answered.
pub(crate) fn of(pending: &Pending, status: i64, body: &[u8], max_answer: usize) -> Web {
    let id = Id::kept(&pending.id);
    if status == 403 && pending.hidden {
        return unknown_tool(id);
    }
    match status {
        200..=299 => success(pending.era, id, body, max_answer),
        400..=499 => {
            let shown = String::from_utf8_lossy(&body[..body.len().min(MAX_ERROR)]);
            failed(pending.era, id, &shown)
        }
        503 => failed(pending.era, id, "The server is busy. Try again later."),
        504 => failed(pending.era, id, "The route took too long. Ask for less, or try again later."),
        _ => failed(pending.era, id, "The route failed. Try again later."),
    }
}

/// A result that says the call did not work.
pub(crate) fn failed(era: Era, id: Id<'_>, message: &str) -> Web {
    complete(era, id, |out| {
        content(out, message);
        out.extend_from_slice(b",\"isError\":true");
    })
}

fn success(era: Era, id: Id<'_>, body: &[u8], max_answer: usize) -> Web {
    let Ok(shown) = std::str::from_utf8(body) else {
        return failed(era, id, "The answer of this route is not text.");
    };
    if shown.len() > max_answer {
        // Not an answer of the declared shape any more, so it is marked as an error.
        let part = &shown[..shown.floor_char_boundary(max_answer)];
        let cut = format!(
            "The answer is {} bytes, more than the {max_answer} that a tool gives. It is cut here. \
             Ask for less, such as fewer items.\n{part}",
            shown.len()
        );
        return failed(era, id, &cut);
    }
    // The body is embedded as it is, so it must be JSON.
    let structured = serde_json::from_str::<&RawValue>(shown)
        .ok()
        .map(RawValue::get)
        .filter(|raw| era == Era::Modern || raw.starts_with('{'));
    complete(era, id, |out| {
        out.reserve(2 * shown.len() + 128);
        content(out, shown);
        if let Some(raw) = structured {
            out.extend_from_slice(b",\"structuredContent\":");
            out.extend_from_slice(raw.as_bytes());
        }
        out.extend_from_slice(b",\"isError\":false");
    })
}

fn content(out: &mut Vec<u8>, message: &str) {
    out.extend_from_slice(b"\"content\":[{\"type\":\"text\",\"text\":");
    text(out, message);
    out.extend_from_slice(b"}]");
}
