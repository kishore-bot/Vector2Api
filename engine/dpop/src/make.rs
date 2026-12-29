//! The side of the client: a key and proofs, for tests (`vector2.testing`) and
//! for `vector2 call`. A server never needs this.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde::Serialize;

use crate::{ALG, b64, thumbprint, token_hash};

/// The claims of a new proof.
pub struct Claims<'a> {
    pub method: &'a str,
    /// The whole address, without query and fragment.
    pub url: &'a str,
    pub token: Option<&'a [u8]>,
    pub nonce: Option<&'a str>,
    /// Seconds since 1970.
    pub now: i64,
}

#[derive(Serialize)]
struct Body<'a> {
    jti: String,
    htm: &'a str,
    htu: &'a str,
    iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
}

/// A P-256 key of a client.
pub struct ClientKey {
    pair: EcdsaKeyPair,
    x: [u8; 32],
    y: [u8; 32],
    pkcs8: Vec<u8>,
}

impl ClientKey {
    /// A new key. `None`: the system gives no random numbers.
    #[must_use]
    pub fn new() -> Option<Self> {
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).ok()?;
        Self::from_pkcs8(document.as_ref())
    }

    #[must_use]
    pub fn from_pkcs8(pkcs8: &[u8]) -> Option<Self> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &SystemRandom::new()).ok()?;
        let point = pair.public_key().as_ref();
        let x = point.get(1..33)?.try_into().ok()?;
        let y = point.get(33..65)?.try_into().ok()?;
        Some(Self { pair, x, y, pkcs8: pkcs8.to_vec() })
    }

    /// The private key as a text, to keep between runs.
    #[must_use]
    pub fn to_text(&self) -> String {
        b64(&self.pkcs8)
    }

    /// A key that [`ClientKey::to_text`] made.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        Self::from_pkcs8(&URL_SAFE_NO_PAD.decode(text.trim()).ok()?)
    }

    #[must_use]
    pub fn thumbprint(&self) -> String {
        thumbprint(&self.x, &self.y)
    }

    /// The public key as a JWK.
    #[must_use]
    pub fn jwk(&self) -> String {
        format!(r#"{{"kty":"EC","crv":"P-256","x":"{}","y":"{}"}}"#, b64(&self.x), b64(&self.y))
    }

    /// A proof for one request, with a new `jti`.
    #[must_use]
    pub fn proof(&self, claims: &Claims<'_>) -> Option<String> {
        let mut jti = [0; 16];
        SystemRandom::new().fill(&mut jti).ok()?;
        let body = Body {
            jti: b64(&jti),
            htm: claims.method,
            htu: claims.url,
            iat: claims.now,
            ath: claims.token.map(token_hash),
            nonce: claims.nonce,
        };
        let header = format!(r#"{{"typ":"dpop+jwt","alg":"{ALG}","jwk":{}}}"#, self.jwk());
        self.sign(&header, &serde_json::to_string(&body).ok()?)
    }

    /// Signs any header and body, so that a test can break each check once.
    #[must_use]
    pub fn sign(&self, header: &str, body: &str) -> Option<String> {
        let signed = format!("{}.{}", b64(header.as_bytes()), b64(body.as_bytes()));
        let signature = self.pair.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
        Some(format!("{signed}.{}", b64(signature.as_ref())))
    }
}
