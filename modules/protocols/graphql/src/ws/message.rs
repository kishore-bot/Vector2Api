//! The messages of `graphql-transport-ws`: reading those of the client, writing
//! ours. A message that cannot be read closes the socket with 4400.

use serde_json::value::RawValue;

use crate::plan::quoted;
use crate::run::request::Members;

/// The longest id of an operation. A UUID has 36 bytes.
const MAX_ID: usize = 128;

pub(super) enum Incoming {
    /// `token`: the payload carries a credential.
    Init { token: bool },
    Ping,
    Pong,
    Subscribe { id: String, payload: Members },
    Complete { id: String },
}

fn text(raw: &RawValue) -> Option<String> {
    serde_json::from_str(raw.get()).ok()
}

/// The payload as an object. `Some(None)`: there is none.
fn payload(members: &Members) -> Option<Option<Members>> {
    match members.get("payload").map(|raw| raw.get()) {
        None | Some("null") => Some(None),
        Some(json) => serde_json::from_str(json).ok().map(Some),
    }
}

/// Whether a member is named like a credential and is set. `headers` is looked
/// into, once.
fn has_token(members: &Members, deep: bool) -> bool {
    members.iter().any(|(name, value)| {
        let name: String = name.chars().filter(|c| !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect();
        match name.as_str() {
            "authorization" | "token" | "authtoken" | "accesstoken" | "bearer" | "apikey" | "cookie" => {
                value.get() != "null"
            }
            "headers" if deep => {
                serde_json::from_str::<Members>(value.get()).is_ok_and(|inner| has_token(&inner, false))
            }
            _ => false,
        }
    })
}

/// None: not a message of the protocol.
pub(super) fn parse(body: &[u8]) -> Option<Incoming> {
    let members: Members = serde_json::from_slice(body).ok()?;
    let id = || members.get("id").and_then(|raw| text(raw)).filter(|id| !id.is_empty() && id.len() <= MAX_ID);
    Some(match text(members.get("type")?)?.as_str() {
        "connection_init" => Incoming::Init { token: payload(&members)?.is_some_and(|all| has_token(&all, true)) },
        "ping" => payload(&members).map(|_| Incoming::Ping)?,
        "pong" => payload(&members).map(|_| Incoming::Pong)?,
        "subscribe" => Incoming::Subscribe { id: id()?, payload: payload(&members)?? },
        "complete" => Incoming::Complete { id: id()? },
        _ => return None,
    })
}

pub(super) fn ack() -> Vec<u8> {
    br#"{"type":"connection_ack"}"#.to_vec()
}

pub(super) fn pong(say: Option<&str>) -> Vec<u8> {
    match say {
        None => br#"{"type":"pong"}"#.to_vec(),
        Some(say) => format!(r#"{{"type":"pong","payload":{{"message":{}}}}}"#, quoted(say)).into_bytes(),
    }
}

/// `body` is JSON already.
pub(super) fn next(id: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(r#"{{"id":{},"type":"next","payload":"#, quoted(id));
    let mut out = Vec::with_capacity(head.len() + body.len() + 1);
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out.push(b'}');
    out
}

/// `errors` is a JSON list.
pub(super) fn error(id: &str, errors: &str) -> Vec<u8> {
    format!(r#"{{"id":{},"type":"error","payload":{errors}}}"#, quoted(id)).into_bytes()
}

pub(super) fn complete(id: &str) -> Vec<u8> {
    format!(r#"{{"id":{},"type":"complete"}}"#, quoted(id)).into_bytes()
}
