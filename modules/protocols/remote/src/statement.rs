//! The signed statement of the caller. It travels with each attempt of a call,
//! lives for seconds and is bound to the receiver, the method and the body.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Serialize};

use crate::identity::{Identity, signed_by};

/// How long a statement may be on its way.
const LIFE_MS: u64 = 10_000;
/// How far the clocks of two services may differ.
pub const SKEW_MS: u64 = 5_000;
/// The longest chain of calls between services.
pub const MOST_DEPTH: u8 = 8;
pub const HEADER: &str = "v2-statement";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    pub from: String,
    pub to: String,
    /// `Contract.method`
    pub method: String,
    body: String,
    /// Whose row rules count. Never empty: `route:PERMISSION`, `route:`, `own`
    /// or `none`.
    pub tag: String,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
    /// What is left of the deadline of the first request.
    pub left_ms: u64,
    pub depth: u8,
    /// A hash of the sender's `Access(roles=..., rules=...)`.
    pub access: String,
    pub ends: u64,
    pub nonce: String,
    /// The `traceparent` of the caller. Signed, so nobody can add one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trace: String,
}

/// Who the call is for, as the app says it.
#[derive(Clone)]
pub struct Claims {
    pub tag: String,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
    pub depth: u8,
    pub trace: String,
}

pub fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

pub fn hash(body: &[u8]) -> String {
    STANDARD.encode(digest(&SHA256, body))
}

/// A new statement for one attempt, as the value of its header.
pub fn make(identity: &Identity, to: &str, access: &str, method: &str, body: &[u8], claims: &Claims, left_ms: u64) -> Option<String> {
    let mut nonce = [0; 16];
    SystemRandom::new().fill(&mut nonce).ok()?;
    let statement = Statement {
        from: identity.name.clone(),
        to: to.into(),
        method: method.into(),
        body: hash(body),
        tag: claims.tag.clone(),
        tenant: claims.tenant.clone(),
        user: claims.user.clone(),
        permissions: claims.permissions.clone(),
        left_ms,
        depth: claims.depth,
        access: hash(access.as_bytes()),
        ends: now_ms() + LIFE_MS,
        nonce: STANDARD.encode(nonce),
        trace: claims.trace.clone(),
    };
    let payload = serde_json::to_vec(&statement).ok()?;
    let signature = identity.sign(&payload)?;
    Some(format!("{}.{}", STANDARD.encode(payload), STANDARD.encode(signature)))
}

/// The statement of `from`, whose certificate is that of this connection.
/// Nothing of it is read before the signature is checked.
pub fn open(header: &str, certificate: &CertificateDer<'_>, from: &str, me: &str, body: &[u8]) -> Result<Statement, &'static str> {
    let (payload, signature) = header.split_once('.').ok_or("the statement has no signature")?;
    let payload = STANDARD.decode(payload).map_err(|_| "the statement is not readable")?;
    let signature = STANDARD.decode(signature).map_err(|_| "the statement is not readable")?;
    if !signed_by(certificate, &payload, &signature) {
        return Err("the statement is not signed by the certificate of this connection");
    }
    let found: Statement = serde_json::from_slice(&payload).map_err(|_| "the statement is not readable")?;
    let now = now_ms();
    if found.from != from {
        return Err("the statement names another service than the certificate");
    }
    if found.to != me {
        return Err("the statement is for another service");
    }
    if found.ends + SKEW_MS < now || found.ends > now + LIFE_MS + SKEW_MS {
        return Err("the statement is too old, or the clocks of the two services differ");
    }
    if found.body != hash(body) {
        return Err("the statement belongs to another body");
    }
    if found.depth > MOST_DEPTH {
        return Err("more than 8 calls between services lead to this one");
    }
    let tag = &found.tag;
    if !(tag.starts_with("route:") || tag == "own" || tag == "none") {
        return Err("the statement does not say whose rules count");
    }
    Ok(found)
}
