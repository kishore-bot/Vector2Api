//! The value of a session cookie: encrypted and bound to its name, so a client
//! can neither read nor change it, nor move it to another cookie.
//!
//! `base64url(version, salt, AES-256-GCM(saved, ends, json))`. Each cookie has a
//! key and a nonce of its own, HKDF-SHA256 of the secret and 32 random bytes:
//! one key with random nonces is good for about 2^32 cookies only.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use v2_schema::base64url;

const VERSION: u8 = 1;
const SALT: usize = 32;
const KEY: usize = 32;
const NONCE: usize = 12;
const TIMES: usize = 16;
const TAG: usize = 16;
/// The longest text that is looked at: more than a browser keeps.
pub const MAX_SEALED: usize = 4096;
/// How far in the future a time of save may be: the clocks of several machines.
const SKEW: u64 = 300;

struct Material;

impl KeyType for Material {
    fn len(&self) -> usize {
        KEY + NONCE
    }
}

fn derived(secret: &[u8], salt: &[u8]) -> Option<(LessSafeKey, Nonce)> {
    let random = Salt::new(HKDF_SHA256, salt).extract(secret);
    let mut out = [0; KEY + NONCE];
    random.expand(&[b"vector2 cookie session 1"], Material).ok()?.fill(&mut out).ok()?;
    let key = UnboundKey::new(&AES_256_GCM, &out[..KEY]).ok()?;
    let nonce = Nonce::try_assume_unique_for_key(&out[KEY..]).ok()?;
    Some((LessSafeKey::new(key), nonce))
}

fn bound(name: &str) -> Vec<u8> {
    [&[VERSION][..], name.as_bytes()].concat()
}

/// The text of the cookie `name`. None when the system gives no random bytes.
#[must_use]
pub fn seal(secret: &[u8], name: &str, saved: u64, ends: u64, json: &[u8]) -> Option<String> {
    let mut salt = [0; SALT];
    SystemRandom::new().fill(&mut salt).ok()?;
    let (key, nonce) = derived(secret, &salt)?;
    let mut data = Vec::with_capacity(TIMES + json.len() + TAG);
    data.extend_from_slice(&saved.to_be_bytes());
    data.extend_from_slice(&ends.to_be_bytes());
    data.extend_from_slice(json);
    key.seal_in_place_append_tag(nonce, Aad::from(bound(name)), &mut data).ok()?;
    let raw = [&[VERSION][..], &salt, &data].concat();
    let mut text = Vec::with_capacity(raw.len().div_ceil(3) * 4);
    base64url::encode_into(&mut text, &raw);
    String::from_utf8(text).ok()
}

/// The JSON of a cookie that one of `secrets` sealed under `name`, and that is
/// not older than it says nor than `age` allows now. Every fault is None.
#[must_use]
pub fn open(secrets: &[&[u8]], name: &str, text: &[u8], now: u64, age: u64) -> Option<Vec<u8>> {
    if text.len() > MAX_SEALED {
        return None;
    }
    let raw = base64url::decode(std::str::from_utf8(text).ok()?)?;
    let (version, rest) = raw.split_first()?;
    if *version != VERSION || rest.len() < SALT + TIMES + TAG {
        return None;
    }
    let (salt, sealed) = rest.split_at(SALT);
    let mut plain = secrets.iter().find_map(|secret| {
        let (key, nonce) = derived(secret, salt)?;
        let mut data = sealed.to_vec();
        let length = key.open_in_place(nonce, Aad::from(bound(name)), &mut data).ok()?.len();
        data.truncate(length);
        Some(data)
    })?;
    let time = |at: usize| Some(u64::from_be_bytes(plain.get(at..at + 8)?.try_into().ok()?));
    let (saved, ends) = (time(0)?, time(8)?);
    // A shorter age counts at once, also for what was saved before.
    if now >= ends.min(saved.saturating_add(age)) || saved > now.saturating_add(SKEW) {
        return None;
    }
    Some(plain.split_off(TIMES))
}

#[cfg(test)]
mod tests;
