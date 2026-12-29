//! Google Cloud Storage signatures (V4 signed URLs, RSA-SHA256), and the signed JWT
//! that the service account exchanges for an access token. Pure functions: the time
//! is a parameter, and the key is read from the PEM text of the service account.
//!
//! Known answers: no published Google value was used. The tests check that a
//! signature made here verifies with the public part of the same key, which the
//! test makes, and that the canonical text has the documented form.

use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use sha2::{Digest, Sha256};
use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::hex;

/// Reads the DER key of a PEM `PRIVATE KEY` block (PKCS#8), as the service account JSON gives it.
pub fn der_of(pem: &str) -> Result<Vec<u8>, Error> {
    use base64::Engine;
    let body: String = pem.lines().filter(|line| !line.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body.trim()).map_err(|_| failed("the service account key is not valid"))
}

/// RSA PKCS#1 v1.5 with SHA-256 over `message`, with the DER (PKCS#8) key.
pub fn rs256(der: &[u8], message: &[u8]) -> Result<Vec<u8>, Error> {
    let key = RsaKeyPair::from_pkcs8(der).map_err(|_| failed("the service account key cannot be used"))?;
    let mut out = vec![0u8; key.public().modulus_len()];
    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message, &mut out)
        .map_err(|_| failed("the service account key cannot sign"))?;
    Ok(out)
}

/// Checks an RS256 signature with the public part of `der`. Used by the tests.
#[cfg(test)]
pub fn verify(der: &[u8], message: &[u8], sig: &[u8]) -> bool {
    let Ok(key) = RsaKeyPair::from_pkcs8(der) else {
        return false;
    };
    let public = ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, key.public().as_ref());
    public.verify(message, sig).is_ok()
}

/// The text that V4 signs: the algorithm, the time, the scope and the hash of the canonical request.
pub fn string_to_sign(stamp: &str, scope: &str, canonical: &str) -> String {
    format!("GOOG4-RSA-SHA256\n{stamp}\n{scope}\n{}", hex::encode(&Sha256::digest(canonical.as_bytes())))
}

/// The canonical request of a GET with only `host` signed, and an unsigned payload.
pub fn canonical(path: &str, query: &[(String, String)], host: &str) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(name, value)| (v2_storage::uri::encode(name, false), v2_storage::uri::encode(value, false)))
        .collect();
    pairs.sort();
    let joined = pairs.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("&");
    format!("GET\n{path}\n{joined}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD")
}

/// The base64url text of bytes, without padding, as JWTs need it.
pub fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeyPair, KeySize};

    use super::*;

    #[test]
    fn canonical_request_has_the_documented_form() {
        let query = vec![("X-Goog-Expires".to_owned(), "60".to_owned()), ("X-Goog-Algorithm".to_owned(), "GOOG4-RSA-SHA256".to_owned())];
        let text = canonical("/b/o.txt", &query, "storage.googleapis.com");
        assert_eq!(text, "GET\n/b/o.txt\nX-Goog-Algorithm=GOOG4-RSA-SHA256&X-Goog-Expires=60\nhost:storage.googleapis.com\n\nhost\nUNSIGNED-PAYLOAD");
    }

    #[test]
    fn pem_body_is_read() {
        let pem = "-----BEGIN PRIVATE KEY-----\nAAEC\n-----END PRIVATE KEY-----\n";
        assert_eq!(der_of(pem).unwrap(), vec![0, 1, 2]);
    }

    #[test]
    fn rs256_round_trip_verifies_with_the_public_part() {
        // No published Google value is used here: a signature made with a fresh key
        // must verify with the same key. A wrong message must not verify.
        let made = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let der = AsDer::<Pkcs8V1Der>::as_der(&made).unwrap().as_ref().to_vec();
        let sig = rs256(&der, b"GOOG4-RSA-SHA256 test").unwrap();
        assert_eq!(sig.len(), 256);
        assert!(verify(&der, b"GOOG4-RSA-SHA256 test", &sig));
        assert!(!verify(&der, b"GOOG4-RSA-SHA256 other", &sig));
    }

    #[test]
    fn string_to_sign_has_four_lines() {
        let text = string_to_sign("20150830T123600Z", "20150830/auto/storage/goog4_request", "canonical");
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "GOOG4-RSA-SHA256");
        assert_eq!(lines[3].len(), 64);
    }
}
