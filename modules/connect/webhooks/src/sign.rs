//! The symmetric scheme of the Standard Webhooks specification: the signed text is
//! `id.timestamp.body`, the MAC is HMAC-SHA256, the header holds `v1,BASE64`
//! values with spaces between, and a secret is `whsec_` and 24 to 64 bytes in base64.

use aws_lc_rs::{hmac, rand};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use v2_sdk::Error;

use crate::errors::{internal, invalid};

const PREFIX: &str = "whsec_";
/// `N` random bytes. No random numbers is a failure, never a weak value.
pub(crate) fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut out = [0; N];
    rand::fill(&mut out).map_err(|_| internal("no random numbers"))?;
    Ok(out)
}

/// A new random id in the form of a UUID (version 4).
pub(crate) fn new_id() -> Result<String, Error> {
    let mut b = random::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

pub(crate) fn new_secret() -> Result<String, Error> {
    Ok(format!("{PREFIX}{}", STANDARD.encode(random::<32>()?)))
}

/// The key bytes of a secret.
pub(crate) fn key_of(secret: &str) -> Result<Vec<u8>, Error> {
    secret
        .strip_prefix(PREFIX)
        .and_then(|text| STANDARD.decode(text).ok())
        .filter(|key| (24..=64).contains(&key.len()))
        .ok_or_else(|| invalid("give a secret of the form whsec_ and 24 to 64 bytes in base64"))
}

fn mac(key: &[u8], id: &str, timestamp: i64, body: &[u8]) -> hmac::Tag {
    let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    context.update(id.as_bytes());
    context.update(b".");
    context.update(timestamp.to_string().as_bytes());
    context.update(b".");
    context.update(body);
    context.sign()
}

/// The `webhook-signature` header: one value for each key.
pub(crate) fn header(keys: &[Vec<u8>], id: &str, timestamp: i64, body: &[u8]) -> String {
    let one = |key: &Vec<u8>| format!("v1,{}", STANDARD.encode(mac(key, id, timestamp, body).as_ref()));
    keys.iter().map(one).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{header, key_of};

    /// The case of the reference library of Standard Webhooks (`test_sign_function`).
    #[test]
    fn signs_like_the_reference_library() {
        let key = key_of("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw").unwrap();
        let signed = header(&[key], "msg_p5jXN8AQM9LWM0D4loKWxJek", 1_614_265_330, br#"{"test": 2432232314}"#);
        assert_eq!(signed, "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
    }
}
