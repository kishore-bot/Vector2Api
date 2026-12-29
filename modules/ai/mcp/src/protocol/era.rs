//! Which revision a request speaks, and the checks of its headers.
//!
//! 2026-07-28 ("modern") says its version in every request and mirrors the method
//! and the tool name into headers. 2025-11-25 and 2025-06-18 ("legacy") start
//! with `initialize`. The server keeps no session for either.

use std::borrow::Cow;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use v2_jsonrpc::{INVALID_PARAMS, Id, error};

use super::methods::Params;
use super::refuse;
use crate::http::{Request, Web};

pub(crate) const MODERN: &str = "2026-07-28";
pub(crate) const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
/// The headers do not match the body.
pub(crate) const HEADER_MISMATCH: i64 = -32020;
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Era {
    Modern,
    Legacy,
}

/// The era of a request.
///
/// # Errors
/// The answer for a request whose headers, version or `_meta` are wrong.
pub(super) fn of(request: &Request<'_>, method: &str, id: Id<'_>, params: &Params<'_>) -> Result<Era, Web> {
    let mismatch = || {
        let message = "Match the MCP headers with the request body.";
        refuse(400, Some(id), HEADER_MISMATCH, message)
    };
    let header = request.header("mcp-protocol-version").map_err(|_| mismatch())?;
    let meta = params.version();
    let modern = header == Some(MODERN) || meta.is_some_and(|version| !LEGACY.contains(&version));
    if !modern {
        // The oldest version served sends the header with every request but the first.
        return match header {
            Some(version) if LEGACY.contains(&version) => Ok(Era::Legacy),
            Some(version) => Err(unsupported(id, version)),
            None if method == "initialize" => Ok(Era::Legacy),
            None => Err(mismatch()),
        };
    }

    let Some(version) = meta.filter(|_| params.has_capabilities()) else {
        let message = "Send _meta with io.modelcontextprotocol/protocolVersion and clientCapabilities.";
        return Err(refuse(400, Some(id), INVALID_PARAMS, message));
    };
    if header != Some(version) {
        return Err(mismatch());
    }
    if version != MODERN {
        return Err(unsupported(id, version));
    }
    if request.header("mcp-method").map_err(|_| mismatch())? != Some(method) {
        return Err(mismatch());
    }
    if method == "tools/call" {
        let named = request.header("mcp-name").map_err(|_| mismatch())?;
        let named = named.and_then(decode).ok_or_else(mismatch)?;
        if Some(&*named) != params.name() {
            return Err(mismatch());
        }
    }
    Ok(Era::Modern)
}

/// A header value, which may be `=?base64?...?=` for a name that no header can hold.
fn decode(value: &str) -> Option<Cow<'_, str>> {
    let Some(coded) = value.strip_prefix("=?base64?").and_then(|rest| rest.strip_suffix("?=")) else {
        return Some(Cow::Borrowed(value));
    };
    let bytes = STANDARD.decode(coded).ok()?;
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

/// Says which revisions the server speaks.
fn unsupported(id: Id<'_>, requested: &str) -> Web {
    let data = serde_json::json!({
        "supported": [MODERN, LEGACY[0], LEGACY[1]],
        "requested": requested,
    });
    let body = error(Some(id), UNSUPPORTED_VERSION, "Unsupported protocol version", Some(&data.to_string()));
    Web::json(400, body)
}
