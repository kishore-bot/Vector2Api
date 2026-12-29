//! The nonce of the server (RFC 9449, sections 8 and 9): the time it was made,
//! sealed with HMAC-SHA256. Every worker with the key checks it without a store,
//! and nobody else can make one.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

/// Seconds for which a nonce counts.
pub const NONCE_LIFE: i64 = 300;
/// A nonce of another machine may be a little ahead of this clock.
const AHEAD: i64 = 30;
const LABEL: &[u8] = b"vector2 dpop nonce\n";

pub struct NonceKey(hmac::Key);

impl NonceKey {
    /// From a secret that several machines share.
    #[must_use]
    pub fn from_secret(secret: &[u8]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, secret))
    }

    /// Random bytes for a key of this run. `None`: the system gives none.
    #[must_use]
    pub fn random() -> Option<[u8; 32]> {
        let mut bytes = [0; 32];
        SystemRandom::new().fill(&mut bytes).ok()?;
        Some(bytes)
    }

    fn tag(&self, time: &[u8; 8]) -> hmac::Tag {
        hmac::sign(&self.0, &[LABEL, time].concat())
    }

    /// A nonce made at `now`, in seconds since 1970.
    #[must_use]
    pub fn make(&self, now: i64) -> String {
        let time = now.to_be_bytes();
        URL_SAFE_NO_PAD.encode([&time[..], self.tag(&time).as_ref()].concat())
    }

    /// When this nonce was made, if it is one of this key and still counts.
    #[must_use]
    pub fn read(&self, nonce: &str, now: i64) -> Option<i64> {
        if nonce.len() > 64 {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(nonce).ok()?;
        let (time, tag) = bytes.split_at_checked(8)?;
        let time: [u8; 8] = time.try_into().ok()?;
        hmac::verify(&self.0, &[LABEL, &time].concat(), tag).ok()?;
        let made = i64::from_be_bytes(time);
        let age = now.checked_sub(made)?;
        (-AHEAD..=NONCE_LIFE).contains(&age).then_some(made)
    }
}
