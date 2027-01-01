//! API keys: `vk_` and 32 random bytes. Only the hash is stored.

use crate::crypto;
use crate::fault::Fault;
use crate::rules::permission;
use crate::secret::Secret;

pub(crate) const PREFIX: &str = "vk_";
pub(crate) const MOST_PER_USER: i64 = 20;
const MOST_LENGTH: usize = 128;

/// A new key and the hash to store.
pub(crate) fn issue() -> Result<(Secret, String), Fault> {
    let key = Secret::new(format!("{PREFIX}{}", crypto::random_token::<32>()?));
    let digest = crypto::digest_hex(key.expose());
    Ok((key, digest))
}

/// The hash under which a key is looked up.
pub(crate) fn lookup(key: &str) -> Option<String> {
    (key.len() <= MOST_LENGTH && key.starts_with(PREFIX)).then(|| crypto::digest_hex(key))
}

/// The cap of a new key: only names that the owner has, sorted, once each.
pub(crate) fn cap(wanted: &[String], owned: &[String]) -> Result<Vec<String>, Fault> {
    let mut cap = wanted.to_vec();
    cap.sort();
    cap.dedup();
    if cap.len() > permission::MOST || !cap.iter().all(|name| owned.contains(name)) {
        return Err(Fault::invalid("permissions: only those of your account, at most 64. What a role gives you cannot be in a key"));
    }
    Ok(cap)
}
