//! The stored answer of a `once=True` route that returns a `Reply`: status,
//! headers and body together, so that a repeat gives the same answer.
//!
//! A row of JSON starts with a JSON character. This form starts with a zero byte,
//! so rows of before are read as they were. A cookie may be a secret, such as a
//! session of the app's own, and a database is read by more people than it: an
//! answer with a cookie is sealed with the `encryption_key` of its database
//! (AES-256-GCM, a new nonce, bound to the row), and without a key it is not
//! stored at all.

use bytes::Bytes;
use http::header::SET_COOKIE;
use http::{HeaderName, HeaderValue, StatusCode};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use v2_config::Config;
use v2_core::Response;
use v2_schema::base64url;

/// The first bytes: the mark, the version, and whether it is sealed.
const PLAIN: [u8; 3] = [0, 1, 0];
const SEALED: [u8; 3] = [0, 1, 1];

/// Whether a stored row holds a `Reply`.
pub(super) fn is_reply(row: &[u8]) -> bool {
    row.first() == Some(&0)
}

/// The keys of each database entry, the current one first.
#[derive(Default)]
pub(crate) struct Keys(Vec<(String, Vec<LessSafeKey>)>);

impl Keys {
    /// `encryption_key` and `old_encryption_keys` of every `[db]` entry.
    pub(super) fn read(config: &mut Config) -> Result<Self, v2_core::StartupError> {
        let mut found = Vec::new();
        for entry in config.entry_kinds().iter().filter(|entry| entry.section == "db") {
            let mut keys = Vec::new();
            if let Some(current) = config.secret(&entry.path(), "encryption_key")? {
                keys.extend(key(&current));
                let old = config.secret(&entry.path(), "old_encryption_keys")?.unwrap_or_default();
                keys.extend(old.split(',').filter_map(key));
            }
            found.push((entry.entry.clone(), keys));
        }
        Ok(Self(found))
    }

    fn of(&self, entry: &str) -> &[LessSafeKey] {
        let found = self.0.iter().find(|(one, _)| one == entry);
        found.map_or(&[], |(_, keys)| keys)
    }
}

/// 32 bytes in base64, as the database module takes them. The key that seals is
/// made from it, so no two uses share one. A wrong text stops the start in the
/// database module, so here it is only no key.
fn key(text: &str) -> Option<LessSafeKey> {
    let url: String = text.trim().chars().map(|c| match c { '+' => '-', '/' => '_', other => other }).collect();
    let raw = base64url::decode(url.trim_end_matches('=')).filter(|raw| raw.len() == 32)?;
    let master = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &raw);
    let derived = ring::hmac::sign(&master, b"vector2 once answer");
    UnboundKey::new(&AES_256_GCM, derived.as_ref()).ok().map(LessSafeKey::new)
}

/// The row of an answer. `row` is the id of the claim, which is bound in.
///
/// # Errors
/// The answer has a cookie and the database has no key.
pub(super) fn write(response: &Response, keys: &Keys, entry: &str, row: &str) -> Result<Vec<u8>, String> {
    let mut plain = Vec::with_capacity(response.body.len() + 128);
    plain.extend_from_slice(&response.status.as_u16().to_be_bytes());
    let count = u16::try_from(response.headers.len()).map_err(|_| "a Reply has too many headers")?;
    plain.extend_from_slice(&count.to_be_bytes());
    for (name, value) in &response.headers {
        for part in [name.as_str().as_bytes(), value.as_bytes()] {
            let length = u32::try_from(part.len()).map_err(|_| "a header of a Reply is too long")?;
            plain.extend_from_slice(&length.to_be_bytes());
            plain.extend_from_slice(part);
        }
    }
    plain.extend_from_slice(&response.body);
    if !response.headers.iter().any(|(name, _)| *name == SET_COOKIE) {
        return Ok([&PLAIN[..], &plain].concat());
    }
    let Some(key) = keys.of(entry).first() else {
        let path = if entry.is_empty() { "db".to_owned() } else { format!("db.{entry}") };
        return Err(format!(
            "once=True stores the answer, and one with a cookie only sealed. Nothing was saved. Store a key \
             with `vector2 secrets set {path}.encryption_key` (32 random bytes in base64)"
        ));
    };
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(|_| "the system gives no random bytes")?;
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(row.as_bytes()), &mut plain)
        .map_err(|_| "the answer is too long to seal")?;
    Ok([&SEALED[..], &nonce, &plain].concat())
}

/// The answer that a row holds. None: it cannot be read, or opened.
pub(super) fn read(stored: &[u8], keys: &Keys, entry: &str, row: &str) -> Option<Response> {
    let (mark, rest) = stored.split_at_checked(PLAIN.len())?;
    let plain = match <[u8; 3]>::try_from(mark).ok()? {
        PLAIN => rest.to_vec(),
        SEALED => {
            let (nonce, sealed) = rest.split_at_checked(NONCE_LEN)?;
            let nonce: [u8; NONCE_LEN] = nonce.try_into().ok()?;
            keys.of(entry).iter().find_map(|key| {
                let mut opened = sealed.to_vec();
                let nonce = Nonce::assume_unique_for_key(nonce);
                let length = key.open_in_place(nonce, Aad::from(row.as_bytes()), &mut opened).ok()?.len();
                opened.truncate(length);
                Some(opened)
            })?
        }
        _ => return None,
    };
    let mut plain = Bytes::from(plain);
    let take = |plain: &mut Bytes, count: usize| (plain.len() >= count).then(|| plain.split_to(count));
    let number = |bytes: Bytes| u16::from_be_bytes([bytes[0], bytes[1]]);
    let status = StatusCode::from_u16(number(take(&mut plain, 2)?)).ok()?;
    let mut response = Response::empty(status);
    for _ in 0..number(take(&mut plain, 2)?) {
        let mut part = || {
            let length = take(&mut plain, 4)?;
            let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]);
            take(&mut plain, usize::try_from(length).ok()?)
        };
        let (name, value) = (part()?, part()?);
        let name = HeaderName::from_bytes(&name).ok()?;
        let value = HeaderValue::from_maybe_shared(value).ok()?;
        response.headers.push((name, value));
    }
    Some(response.body(plain))
}

#[cfg(test)]
mod tests {
    use http::header::CONTENT_TYPE;

    use super::*;

    fn keys(text: &str) -> Keys {
        Keys(vec![(String::new(), key(text).into_iter().collect())])
    }

    fn answer(cookie: bool) -> Response {
        let mut response = Response::json(br#"{"a":1}"#.to_vec());
        response.status = StatusCode::CREATED;
        if cookie {
            response = response.header(SET_COOKIE, HeaderValue::from_static("theme=secret-value"));
        }
        response
    }

    #[test]
    fn a_reply_comes_back_as_it_was_and_a_cookie_is_never_in_the_open() {
        let keys = keys("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=");
        for cookie in [false, true] {
            let made = answer(cookie);
            let row = write(&made, &keys, "", "row-1").expect("written");
            assert!(is_reply(&row));
            assert!(!row.windows(12).any(|one| one == b"secret-value"));
            let found = read(&row, &keys, "", "row-1").expect("read");
            assert_eq!((found.status, &found.body), (made.status, &made.body));
            assert_eq!(found.headers, made.headers);
            assert!(found.headers.iter().any(|(name, _)| *name == CONTENT_TYPE));
            if cookie {
                // Another row, another key and a changed byte do not open it.
                assert!(read(&row, &keys, "", "row-2").is_none());
                assert!(read(&row, &self::keys("eHl6MzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="), "", "row-1").is_none());
                let mut changed = row.clone();
                *changed.last_mut().expect("bytes") ^= 1;
                assert!(read(&changed, &keys, "", "row-1").is_none());
                assert!(write(&made, &Keys::default(), "", "row-1").is_err());
            }
        }
        assert!(!is_reply(br#"{"a":1}"#));
        for broken in [&[0][..], &[0, 1, 0, 1], &[0, 2, 0], &[0, 1, 0, 0, 200, 0, 9]] {
            assert!(read(broken, &keys, "", "row-1").is_none(), "{broken:?}");
        }
    }
}
