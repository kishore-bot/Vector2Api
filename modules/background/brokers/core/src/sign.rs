//! The signature of a message: HMAC-SHA256 over its tenant, key and exact body.
//! So a tenant in a header is believed only when this app, or one that has the
//! same secret, wrote it.

use aws_lc_rs::{digest, hmac};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

/// Each part with its length, so that no part can run into the next.
fn joined(parts: &[&[u8]]) -> Vec<u8> {
    let mut all = Vec::with_capacity(parts.iter().map(|part| part.len() + 8).sum());
    for part in parts {
        all.extend_from_slice(&(part.len() as u64).to_le_bytes());
        all.extend_from_slice(part);
    }
    all
}

pub(crate) fn sign(secret: &str, tenant: &str, key: &str, body: &[u8]) -> String {
    sign_parts(secret, &[tenant.as_bytes(), key.as_bytes(), body])
}

/// Compared in constant time.
pub(crate) fn good(secret: &str, tenant: &str, key: &str, body: &[u8], signature: &str) -> bool {
    good_parts(secret, &[tenant.as_bytes(), key.as_bytes(), body], signature)
}

/// The signature of any parts, each with its length before it.
#[must_use]
pub fn sign_parts(secret: &str, parts: &[&[u8]]) -> String {
    let mac = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hex(hmac::sign(&mac, &joined(parts)).as_ref())
}

/// Compared in constant time.
#[must_use]
pub fn good_parts(secret: &str, parts: &[&[u8]], signature: &str) -> bool {
    let mac = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    unhex(signature).is_some_and(|tag| hmac::verify(&mac, &joined(parts), &tag).is_ok())
}

/// A short stable name for parts of any length, as a key of a table.
#[must_use]
pub fn fingerprint(parts: &[&str]) -> String {
    let parts: Vec<&[u8]> = parts.iter().map(|part| part.as_bytes()).collect();
    hex(digest::digest(&digest::SHA256, &joined(&parts)).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_tenant_key_or_body_is_not_believed() {
        let secret = "s".repeat(32);
        let made = sign(&secret, "acme", "", b"{}");
        assert!(good(&secret, "acme", "", b"{}", &made));
        assert!(!good(&secret, "other", "", b"{}", &made));
        assert!(!good(&secret, "acm", "e", b"{}", &made));
        assert!(!good(&secret, "acme", "", b"[]", &made));
        assert!(!good(&secret, "acme", "", b"{}", "zz"));
        assert_ne!(fingerprint(&["a", "bc"]), fingerprint(&["ab", "c"]));
    }
}
