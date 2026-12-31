//! The messages of MCP over stdio: revision 2026-07-28, which names its version
//! in every request, and the two older ones that start with `initialize`.

use serde_json::{Value, json};
use v2_jsonrpc::{INVALID_PARAMS, Id, Limits, METHOD_NOT_FOUND, error, read, result};

use crate::tools::{self, Project};

pub const MODERN: &str = "2026-07-28";
pub const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
const UNSUPPORTED_VERSION: i64 = -32022;
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
/// How long a client may keep the list of tools.
const KEEP_MS: u64 = 3_600_000;

const INSTRUCTIONS: &str = "What this project has. Call find and guide before writing code, who_uses before \
changing something, check after a change, finish at the end. `ask` findings need a person; never work around them.";

pub fn too_long() -> Vec<u8> {
    error(None, v2_jsonrpc::INVALID_REQUEST, "The message is over 256 KiB.", None)
}

fn server() -> Value {
    json!({ "name": "vector2-context", "version": env!("CARGO_PKG_VERSION") })
}

fn done(id: Id<'_>, value: &Value) -> Vec<u8> {
    result(id, |out| {
        // Writing a value into a vector cannot fail.
        let _ = serde_json::to_writer(out, value);
    })
}

/// The answer of one message, or None for a notification.
pub fn answer(project: &Project, message: &[u8]) -> Option<Vec<u8>> {
    let message = match read(message, &Limits::default()) {
        Ok(message) => message,
        Err(fault) => return Some(error(None, fault.code(), fault.message(), None)),
    };
    let id = message.id?;
    let params: Value = message
        .params
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
        .unwrap_or(Value::Null);
    let version = params.get("_meta").and_then(|meta| meta.get(VERSION_KEY)).and_then(Value::as_str);
    let modern = version.is_some_and(|version| !LEGACY.contains(&version));
    if let Some(version) = version.filter(|version| modern && *version != MODERN) {
        let data = json!({ "supported": [MODERN, LEGACY[0], LEGACY[1]], "requested": version });
        let data = data.to_string();
        return Some(error(Some(id), UNSUPPORTED_VERSION, "Unsupported protocol version", Some(&data)));
    }
    let mut value = match &*message.method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked.filter(|one| LEGACY.contains(one)).unwrap_or(LEGACY[0]);
            json!({ "protocolVersion": version, "capabilities": { "tools": {} },
                    "serverInfo": server(), "instructions": INSTRUCTIONS })
        }
        "ping" => json!({}),
        "server/discover" => json!({
            "supportedVersions": [MODERN, LEGACY[0], LEGACY[1]], "capabilities": { "tools": {} },
            "instructions": INSTRUCTIONS, "ttlMs": KEEP_MS, "cacheScope": "private" }),
        "tools/list" => {
            let mut list = json!({ "tools": tools::list() });
            if modern {
                list["ttlMs"] = KEEP_MS.into();
                list["cacheScope"] = "private".into();
            }
            list
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let Some(called) = tools::call(project, name, &arguments) else {
                return Some(error(Some(id), INVALID_PARAMS, "Unknown tool. See tools/list.", None));
            };
            let (text, failed) = match called {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
        }
        _ => return Some(error(Some(id), METHOD_NOT_FOUND, "Unknown method.", None)),
    };
    if modern {
        value["resultType"] = "complete".into();
        value["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": server() });
    }
    Some(done(id, &value))
}
