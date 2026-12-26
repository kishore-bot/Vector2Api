//! AES-256-GCM with a random nonce, the result in base64url.

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use aws_lc_rs::hmac;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use v2_sdk::Error;

pub(crate) struct Sealer {
    key: RandomizedNonceKey,
    /// Also bound into each sealed text.
    purpose: &'static str,
}

fn failed() -> Error {
    Error::failed("oidc", "a cookie could not be sealed")
}

impl Sealer {
    /// A key of its own for each purpose, derived from the secret.
    pub(crate) fn new(secret: &[u8], purpose: &'static str) -> Result<Self, Error> {
        let derived = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), purpose.as_bytes());
        let key = RandomizedNonceKey::new(&AES_256_GCM, derived.as_ref()).map_err(|_| failed())?;
        Ok(Self { key, purpose })
    }

    pub(crate) fn seal(&self, plain: Vec<u8>) -> Result<String, Error> {
        let mut data = plain;
        let nonce = self
            .key
            .seal_in_place_append_tag(Aad::from(self.purpose.as_bytes()), &mut data)
            .map_err(|_| failed())?;
        let mut out = nonce.as_ref().to_vec();
        out.extend_from_slice(&data);
        Ok(URL_SAFE_NO_PAD.encode(out))
    }

    /// `None` for anything that was not sealed with this key, or was changed.
    pub(crate) fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() > 8192 {
            return None;
        }
        let mut data = URL_SAFE_NO_PAD.decode(sealed).ok()?;
        if data.len() < NONCE_LEN {
            return None;
        }
        let mut body = data.split_off(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(&data).ok()?;
        let length = self.key.open_in_place(nonce, Aad::from(self.purpose.as_bytes()), &mut body).ok()?.len();
        body.truncate(length);
        Some(body)
    }
}
