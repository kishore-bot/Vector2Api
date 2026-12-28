//! Which key signs, and which keys still count, at one moment.
//!
//! The keys of the settings (`login.key`, `login.previous`) come first. Each
//! change of `vector2 login rotate-key` adds one row with the time it starts to
//! sign. A key counts until the last token that it may have signed has ended.

use std::sync::Arc;

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};

use crate::crypto;

/// How far the clock of another machine may be ahead.
pub(crate) const SKEW: i64 = 60;

/// One key: the public half, and the private one while it may sign.
pub(crate) struct Key {
    pub(crate) kid: String,
    pub(crate) point: Vec<u8>,
    pair: Option<EcdsaKeyPair>,
}

impl Key {
    /// A private key as OpenSSL writes it in DER: PKCS#8, or SEC 1 (RFC 5915), which
    /// `openssl genpkey` of OpenSSL 3 gives for the same command.
    pub(crate) fn from_der(der: &[u8]) -> Option<Self> {
        let pair = EcdsaKeyPair::from_private_key_der(&ECDSA_P256_SHA256_FIXED_SIGNING, der).ok()?;
        let point = pair.public_key().as_ref().to_vec();
        let kid = crypto::hex(&crypto::sha256(&point)[..8]);
        Some(Self { kid, point, pair: Some(pair) })
    }

    /// The same key, which only checks from now on.
    pub(crate) fn public_only(self) -> Self {
        Self { pair: None, ..self }
    }
}

/// One change of the key, as the database has it.
pub(crate) struct Change {
    /// 1 for the first change, one more for each next one.
    pub(crate) generation: i64,
    /// Seconds since 1970 from which this key signs.
    pub(crate) starts: i64,
    /// The keys before it stop counting when it starts (a key that leaked).
    pub(crate) alone: bool,
    pub(crate) key: Arc<Key>,
}

struct Entry {
    key: Arc<Key>,
    from: i64,
    until: i64,
}

/// The keys in the order in which they are asked: the newest first.
pub(crate) struct Ring(Vec<Entry>);

/// Until when the keys of `generation` count: until the last token that they
/// signed before a later key started has ended.
pub(crate) fn until(changes: &[Change], generation: i64, access: i64) -> i64 {
    let later = changes.iter().filter(|change| change.generation > generation);
    let ends = later.map(|c| if c.alone { c.starts } else { c.starts.saturating_add(access + SKEW) });
    ends.min().unwrap_or(i64::MAX)
}

impl Ring {
    /// `settings`: the current key, then the previous one. `changes`: by generation.
    pub(crate) fn new(settings: &[Arc<Key>], changes: &[Change], access: i64) -> Self {
        let rotated = changes.iter().rev().map(|change| Entry {
            key: Arc::clone(&change.key),
            from: change.starts,
            until: until(changes, change.generation, access),
        });
        let first = settings.iter().map(|key| Entry {
            key: Arc::clone(key),
            from: i64::MIN,
            until: until(changes, 0, access),
        });
        Self(rotated.chain(first).collect())
    }

    pub(crate) fn signing(&self, now: i64) -> Option<(&str, &EcdsaKeyPair)> {
        let mut live = self.0.iter().filter(|e| e.from <= now && now < e.until);
        live.find_map(|e| e.key.pair.as_ref().map(|pair| (e.key.kid.as_str(), pair)))
    }

    /// The key with this id while it counts. One that does not sign yet counts
    /// too: the clock of the machine that signed with it may be ahead.
    pub(crate) fn checking(&self, kid: &str, now: i64) -> Option<&Key> {
        self.0.iter().find(|e| e.key.kid == kid && now < e.until).map(|e| &*e.key)
    }

    /// Every key that counts, each once.
    pub(crate) fn published(&self, now: i64) -> impl Iterator<Item = &Key> {
        let live: Vec<&Key> = self.0.iter().filter(|e| now < e.until).map(|e| &*e.key).collect();
        let first = |at: &usize| !live[..*at].iter().any(|one| one.kid == live[*at].kid);
        (0..live.len()).filter(first).map(|at| live[at]).collect::<Vec<_>>().into_iter()
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING as P256, ECDSA_P384_SHA384_FIXED_SIGNING as P384};

    use super::*;

    #[test]
    fn both_forms_of_openssl_are_the_same_key() {
        let made = EcdsaKeyPair::generate_pkcs8(&P256, &SystemRandom::new()).expect("random numbers");
        let pkcs8 = made.as_ref();
        // The SEC 1 key stands inside: SEQUENCE, version 1, 32 bytes.
        let inside = pkcs8.windows(5).position(|part| part == [0x02, 0x01, 0x01, 0x04, 0x20]).expect("a key") - 2;
        let one = Key::from_der(pkcs8).expect("PKCS#8");
        let same = Key::from_der(&pkcs8[inside..]).expect("SEC 1");
        assert_eq!(one.kid, same.kid);
    }

    #[test]
    fn another_curve_or_no_key_is_refused() {
        let made = EcdsaKeyPair::generate_pkcs8(&P384, &SystemRandom::new()).expect("random numbers");
        assert!(Key::from_der(made.as_ref()).is_none());
        assert!(Key::from_der(b"").is_none() && Key::from_der(&[0x30; 121]).is_none());
    }
}
