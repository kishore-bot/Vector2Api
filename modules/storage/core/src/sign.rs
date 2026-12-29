//! The signature of links: HMAC-SHA256 over a fixed text. The text of each kind of
//! link starts with a different word, so one kind never checks as the other.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use v2_sdk::Error;

use crate::error::failed;
use crate::hex;

type HmacSha256 = Hmac<Sha256>;

/// The signature of `message` under `key`, in lower-case hex.
pub fn sign(key: &[u8], message: &[u8]) -> Result<String, Error> {
    let mac = keyed(key, message)?;
    Ok(hex::encode(&mac.finalize().into_bytes()))
}

/// Whether `signature` (hex) is the signature of `message`. The comparison takes
/// the same time wherever the first difference is.
pub fn verify(key: &[u8], message: &[u8], signature: &str) -> Result<bool, Error> {
    let Some(bytes) = hex::decode(signature) else {
        return Ok(false);
    };
    Ok(keyed(key, message)?.verify_slice(&bytes).is_ok())
}

fn keyed(key: &[u8], message: &[u8]) -> Result<HmacSha256, Error> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| failed("the signing key cannot be used"))?;
    mac.update(message);
    Ok(mac)
}
