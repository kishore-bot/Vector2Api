//! The request of GraphQL over HTTP: `query`, `operationName`, `variables`, and
//! the SHA-256 of a known document.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::value::RawValue;

use super::Incoming;
use super::cache::Cache;
use super::problem::Refused;
use crate::known::{Known, hash};
use crate::lang::Document;
use crate::settings::Config;

pub(crate) struct Asked {
    pub document: Arc<Document>,
    pub operation_name: Option<String>,
    pub variables: HashMap<String, Box<RawValue>>,
}

pub(crate) type Members = HashMap<String, Box<RawValue>>;

fn text(members: &Members, name: &str) -> Result<Option<String>, Refused> {
    match members.get(name).map(|raw| raw.get()) {
        None | Some("null") => Ok(None),
        Some(json) => serde_json::from_str(json)
            .map(Some)
            .map_err(|_| Refused::invalid(format!("{name} must be a text"))),
    }
}

fn object(members: &Members, name: &str) -> Result<Members, Refused> {
    match members.get(name).map(|raw| raw.get()) {
        None | Some("null") => Ok(Members::new()),
        Some(json) => serde_json::from_str(json).map_err(|_| Refused::invalid(format!("{name} must be an object"))),
    }
}

/// `%XX` and `+` of a query string.
fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(out).ok()
}

/// The parameters of a GET as the members of a body.
fn of_query(query: &str) -> Result<Members, Refused> {
    let wrong = || Refused::invalid("the query string cannot be read");
    let mut members = Members::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (decoded(name).ok_or_else(wrong)?, decoded(value).ok_or_else(wrong)?);
        let json = match name.as_str() {
            "variables" | "extensions" => value,
            _ => serde_json::Value::from(value).to_string(),
        };
        let raw = RawValue::from_string(json).map_err(|_| wrong())?;
        if members.insert(name, raw).is_some() {
            return Err(wrong());
        }
    }
    Ok(members)
}

fn of_body(incoming: &Incoming<'_>) -> Result<Members, Refused> {
    // No other type: a form of a foreign page cannot send this one.
    let kind = incoming.content_type.unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    if !kind.eq_ignore_ascii_case("application/json") {
        return Err(Refused::new(415, "E_MEDIA_TYPE", "send the body as content-type application/json"));
    }
    serde_json::from_slice(incoming.body).map_err(|_| Refused::invalid("the body must be one JSON object"))
}

/// The hash that names a known document: `documentId = "sha256:HEX"`, or
/// `extensions.persistedQuery.sha256Hash`.
fn named(members: &Members) -> Result<Option<String>, Refused> {
    if let Some(id) = text(members, "documentId")? {
        let hex = id.strip_prefix("sha256:").ok_or_else(|| Refused::invalid("documentId must be sha256:HEX"))?;
        return Ok(Some(hex.to_ascii_lowercase()));
    }
    let persisted = object(&object(members, "extensions")?, "persistedQuery")?;
    Ok(text(&persisted, "sha256Hash")?.map(|hex| hex.to_ascii_lowercase()))
}

fn document(members: &Members, known: &Known, config: &Config, cache: &Cache) -> Result<Arc<Document>, Refused> {
    let id = named(members)?;
    let Some(query) = text(members, "query")? else {
        let id = id.ok_or_else(|| Refused::invalid("query is missing"))?;
        let found = known.get(&id).cloned();
        return found.ok_or_else(|| Refused::new(400, "E_UNKNOWN_DOCUMENT", "PersistedQueryNotFound"));
    };
    if query.len() > config.max_document {
        let why = format!("the document is longer than {} bytes", config.max_document);
        return Err(Refused::new(413, "E_TOO_LARGE", why));
    }
    let found = (!known.is_empty() || id.is_some()).then(|| hash(&query));
    if id.is_some() && id != found {
        return Err(Refused::invalid("the SHA-256 does not fit the query"));
    }
    if let Some(document) = found.and_then(|hash| known.get(&hash)) {
        return Ok(document.clone());
    }
    if config.only_known {
        return Err(Refused::new(403, "E_FORBIDDEN", "only known documents are taken"));
    }
    Ok(cache.parsed(&query, config.max_tokens)?)
}

pub(super) fn read(
    incoming: &Incoming<'_>,
    known: &Known,
    config: &Config,
    cache: &Cache,
) -> Result<Asked, Refused> {
    // Only a POST has a body that counts. A HEAD is a GET here.
    let members = match incoming.method {
        "POST" => of_body(incoming)?,
        _ => of_query(incoming.query)?,
    };
    of_members(&members, known, config, cache)
}

/// The request of members that are read already, such as the payload of a
/// `subscribe` message.
pub(crate) fn of_members(members: &Members, known: &Known, config: &Config, cache: &Cache) -> Result<Asked, Refused> {
    Ok(Asked {
        document: document(members, known, config, cache)?,
        operation_name: text(members, "operationName")?,
        variables: object(members, "variables")?,
    })
}
