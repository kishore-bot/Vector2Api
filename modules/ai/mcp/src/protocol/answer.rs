//! The answers of the protocol.

use v2_jsonrpc::{Id, error, result};

use super::Era;
use crate::http::Web;

/// What names this server in a result of 2026-07-28, and in `initialize`.
pub(super) const SERVER_INFO: &str = concat!("{\"name\":\"vector2api\",\"version\":\"", env!("CARGO_PKG_VERSION"), "\"}");

/// A JSON-RPC error.
pub(crate) fn refuse(status: u16, id: Option<Id<'_>>, code: i64, message: &str) -> Web {
    Web::json(status, error(id, code, message, None))
}

/// A result object. `fields` writes its members, without the braces. 2026-07-28
/// adds the type of the result and the server.
pub(crate) fn complete(era: Era, id: Id<'_>, fields: impl FnOnce(&mut Vec<u8>)) -> Web {
    Web::Json(result(id, |out| {
        out.push(b'{');
        let start = out.len();
        fields(out);
        if era == Era::Modern {
            if out.len() > start {
                out.push(b',');
            }
            out.extend_from_slice(b"\"resultType\":\"complete\",\"_meta\":{\"io.modelcontextprotocol/serverInfo\":");
            out.extend_from_slice(SERVER_INFO.as_bytes());
            out.push(b'}');
        }
        out.push(b'}');
    }))
}
