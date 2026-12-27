//! Refresh tokens: `<session>.<secret>`, or `<session>.<secret>.<jkt>` when bound. Each works once; only the hash of the
//! newest secret is stored.

use crate::crypto;
use crate::fault::Fault;
use crate::secret::Secret;

/// A new token of the session, and the hash to store. `key`: the thumbprint that
/// the token is bound to (DPoP). It stands in the token, and the hash covers it,
/// so it cannot be changed or taken out.
pub(crate) fn issue(session: &str, key: Option<&str>) -> Result<(Secret, String), Fault> {
    let secret = Secret::new(crypto::random_token::<32>()?);
    let secret = match key {
        Some(key) => Secret::new(format!("{}.{key}", secret.expose())),
        None => secret,
    };
    let digest = crypto::digest_hex(secret.expose());
    Ok((Secret::new(format!("{session}.{}", secret.expose())), digest))
}

/// The name of a session that may be shown: the hash of its id. An access token
/// carries it, so whoever reads one cannot end or refresh the session with it.
pub(crate) fn public_id(session: &str) -> String {
    let mut name = crypto::digest_hex(session);
    name.truncate(32);
    name
}

/// The session id of a token, the hash of the rest, and the key it is bound to.
pub(crate) fn read(token: &str) -> Option<(&str, String, Option<&str>)> {
    if token.len() > 128 || !token.is_ascii() {
        return None;
    }
    let (session, secret) = token.split_once('.')?;
    let good = session.len() == 32 && session.bytes().all(|b| b.is_ascii_hexdigit()) && !secret.is_empty();
    let key = secret.split_once('.').map(|(_, key)| key);
    good.then(|| (session, crypto::digest_hex(secret), key))
}
