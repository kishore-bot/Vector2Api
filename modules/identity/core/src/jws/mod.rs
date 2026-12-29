//! A token in the compact form of RFC 7515: `header.payload.signature`, each part
//! strict base64url. Only one signature can exist in this form.

mod header;

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::alg::Alg;

pub(crate) use header::plain_kid;

/// The largest token, the same as the engine takes (`engine/security/src/auth.rs`).
pub const MAX_TOKEN: usize = 8192;

/// A token taken apart. Its signature is NOT yet checked.
pub struct Token<'a> {
    pub(crate) alg: Alg,
    pub(crate) kid: Option<String>,
    /// The bytes that the signature covers.
    pub(crate) signed: &'a [u8],
    pub(crate) signature: Vec<u8>,
    payload: Vec<u8>,
}

/// Strict base64url: no padding, no other alphabet, no stray bits at the end.
pub(crate) fn decode(part: &[u8]) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(part).ok()
}

impl<'a> Token<'a> {
    /// Takes a token apart. `None` for any form that is not accepted: too long, not
    /// three parts, bad base64, an algorithm that is not allowed, a header with
    /// `crit` or with a key of its own.
    #[must_use]
    pub fn parse(token: &'a [u8]) -> Option<Self> {
        if token.is_empty() || token.len() > MAX_TOKEN {
            return None;
        }
        let mut parts = token.split(|&byte| byte == b'.');
        let (head, body, tail) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || head.is_empty() || body.is_empty() || tail.is_empty() {
            return None;
        }
        let (alg, kid) = header::read(&decode(head)?)?;
        Some(Self {
            alg,
            kid,
            signed: &token[..head.len() + 1 + body.len()],
            signature: decode(tail)?,
            payload: decode(body)?,
        })
    }

    /// The payload, before anything was verified. Use it only to pick which
    /// settings verify this token.
    #[must_use]
    pub fn unverified_payload(&self) -> &[u8] {
        &self.payload
    }
}

impl fmt::Debug for Token<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({}, hidden)", self.alg.name())
    }
}
