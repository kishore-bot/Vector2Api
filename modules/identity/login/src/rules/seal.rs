//! Secrets that the database keeps sealed: AES-256-GCM. The text is
//! `nonce || sealed || tag` in hex, bound to what it belongs to.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use zeroize::Zeroizing;

use crate::crypto;
use crate::fault::Fault;
use crate::secret::Secret;

const NONCE: usize = 12;

/// The key that seals, and an older one that still opens.
pub(crate) struct Sealer {
    keys: Vec<LessSafeKey>,
}

fn key(text: &str) -> Option<LessSafeKey> {
    let raw = Zeroizing::new(STANDARD.decode(text.trim()).ok()?);
    Some(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &raw).ok()?))
}

impl Sealer {
    /// `Err` names the secret that is wrong.
    pub(crate) fn new(data: &Secret, previous: Option<&Secret>) -> Result<Self, &'static str> {
        let mut keys = vec![key(data.expose()).ok_or("login.data")?];
        if let Some(previous) = previous {
            keys.push(key(previous.expose()).ok_or("login.previous_data")?);
        }
        Ok(Self { keys })
    }

    pub(crate) fn seal(&self, secret: &[u8], belongs_to: &str) -> Result<String, Fault> {
        let nonce = crypto::random::<NONCE>()?;
        let mut sealed = secret.to_vec();
        self.keys[0]
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(belongs_to), &mut sealed)
            .map_err(|_| Fault::internal("a secret could not be sealed"))?;
        let mut out = nonce.to_vec();
        out.append(&mut sealed);
        Ok(crypto::hex(&out))
    }

    /// The secret, and whether an older key sealed it.
    pub(crate) fn open_any(&self, sealed: &str, belongs_to: &str) -> Option<(Zeroizing<Vec<u8>>, bool)> {
        let bytes = crypto::unhex(sealed)?;
        let (nonce, body) = bytes.split_first_chunk::<NONCE>()?;
        self.keys.iter().enumerate().find_map(|(at, key)| {
            let mut body = Zeroizing::new(body.to_vec());
            let length = key
                .open_in_place(Nonce::assume_unique_for_key(*nonce), Aad::from(belongs_to), &mut body)
                .ok()?
                .len();
            body.truncate(length);
            Some((body, at > 0))
        })
    }

    pub(crate) fn open(&self, sealed: &str, belongs_to: &str) -> Option<Zeroizing<Vec<u8>>> {
        self.open_any(sealed, belongs_to).map(|(secret, _)| secret)
    }
}
