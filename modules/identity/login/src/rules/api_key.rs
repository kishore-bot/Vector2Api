//! API keys: `vk_` and 32 random bytes. Only the hash is stored.

use crate::crypto;
use crate::fault::Fault;
use crate::rules::permission;
use crate::secret::Secret;

pub(crate) const PREFIX: &str = "vk_";
pub(crate) const MOST_PER_USER: i64 = 20;
const MOST_LENGTH: usize = 128;
/// How much of a wrong name the answer repeats.
const SHOWN: usize = 64;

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

/// The cap of a new key: only names that the owner has, sorted, once each. `owned` is
/// what the account has and `given` what this request may do, which is also what roles
/// give. The engine asks both again at each use of the key, so a name here is never
/// more than a ceiling.
pub(crate) fn cap(wanted: &[String], owned: &[String], given: &[String]) -> Result<Vec<String>, Fault> {
    let mut cap = wanted.to_vec();
    cap.sort();
    cap.dedup();
    if cap.len() > permission::MOST {
        return Err(Fault::invalid("permissions: at most 64"));
    }
    if let Some(name) = cap.iter().find(|name| !owned.contains(name) && !given.contains(name)) {
        let name: String = name.chars().take(SHOWN).collect();
        return Err(Fault::invalid(format!("permissions: you do not have {name:?}, so a key cannot have it")));
    }
    Ok(cap)
}
