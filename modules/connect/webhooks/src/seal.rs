//! Stored secrets: AES-256-GCM, `nonce || sealed || tag` in base64, bound to the
//! tenant and the row, so that a copied cell opens nowhere else.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use v2_sdk::Error;

use crate::errors::{internal, invalid};
use crate::sign;

const NONCE: usize = 12;

/// The sealed secrets of one row, sealed again.
pub(crate) struct Renewed {
    /// The secret as it was read: the row is changed only while it holds this.
    pub(crate) was: String,
    pub(crate) secret: String,
    pub(crate) old: Option<String>,
}

pub(crate) struct Sealer {
    keys: Vec<LessSafeKey>,
}

fn key(text: &str) -> Option<LessSafeKey> {
    let raw = STANDARD.decode(text.trim()).ok()?;
    Some(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &raw).ok()?))
}

impl Sealer {
    pub(crate) fn new(data: &str, previous: &str) -> Result<Self, Error> {
        let wrong = |name| {
            invalid(format!("webhooks: set the secret {name} to 32 random bytes in base64 (`vector2 secrets set {name}`)"))
        };
        let mut keys = vec![key(data).ok_or_else(|| wrong("webhooks.data"))?];
        if !previous.is_empty() {
            keys.push(key(previous).ok_or_else(|| wrong("webhooks.previous_data"))?);
        }
        Ok(Self { keys })
    }

    pub(crate) fn seal(&self, secret: &str, belongs_to: &str) -> Result<String, Error> {
        let nonce = sign::random::<NONCE>()?;
        let mut body = secret.as_bytes().to_vec();
        self.keys[0]
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(belongs_to), &mut body)
            .map_err(|_| internal("a secret could not be sealed"))?;
        let mut out = nonce.to_vec();
        out.append(&mut body);
        Ok(STANDARD.encode(out))
    }

    /// The signing key inside a sealed secret.
    pub(crate) fn open(&self, sealed: &str, belongs_to: &str) -> Result<Vec<u8>, Error> {
        let (text, _) = self.text(sealed, belongs_to)?;
        sign::key_of(&text)
    }

    /// `secret` and `old` of a row as they are to be stored when one of them was
    /// sealed with `previous_data`: with the key of today, so that the old one
    /// can be taken away once every row was used. `None`: nothing to change.
    pub(crate) fn renewed(&self, secret: &str, old: Option<&str>, belongs_to: &str) -> Option<Renewed> {
        if self.keys.len() < 2 {
            return None;
        }
        let again = |sealed: &str| match self.text(sealed, belongs_to) {
            Ok((text, true)) => self.seal(&text, belongs_to).ok(),
            _ => None,
        };
        let (new, new_old) = (again(secret), old.and_then(again));
        if new.is_none() && new_old.is_none() {
            return None;
        }
        Some(Renewed {
            was: secret.to_owned(),
            secret: new.unwrap_or_else(|| secret.to_owned()),
            old: new_old.or_else(|| old.map(str::to_owned)),
        })
    }

    /// The text, and whether `previous_data` sealed it.
    fn text(&self, sealed: &str, belongs_to: &str) -> Result<(String, bool), Error> {
        let lost = || internal("a stored secret cannot be opened; check the secret webhooks.data");
        let bytes = STANDARD.decode(sealed).map_err(|_| lost())?;
        let (nonce, body) = bytes.split_first_chunk::<NONCE>().ok_or_else(lost)?;
        let text = self.keys.iter().enumerate().find_map(|(at, key)| {
            let mut body = body.to_vec();
            let nonce = Nonce::assume_unique_for_key(*nonce);
            let length = key.open_in_place(nonce, Aad::from(belongs_to), &mut body).ok()?.len();
            body.truncate(length);
            String::from_utf8(body).ok().map(|text| (text, at > 0))
        });
        text.ok_or_else(lost)
    }
}

#[cfg(test)]
mod tests {
    use super::Sealer;
    use crate::sign::new_secret;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    #[test]
    fn a_secret_opens_only_where_it_belongs() {
        let sealer = Sealer::new(KEY, "").unwrap();
        let sealed = sealer.seal(&new_secret().unwrap(), "acme/1").unwrap();
        assert!(sealer.open(&sealed, "acme/1").is_ok());
        assert!(sealer.open(&sealed, "other/1").is_err());
        assert!(Sealer::new("", "").is_err());
    }
}
