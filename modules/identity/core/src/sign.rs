//! Signing with the client's own private key, for `private_key_jwt` (RFC 7523,
//! OpenID Connect Core section 9).

use std::fmt;

use aws_lc_rs::rand::{SystemRandom, fill};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::json;
use zeroize::Zeroizing;

use crate::alg::Alg;
use crate::error::Setup;

/// How long one assertion holds, in seconds.
const LIFE: u64 = 60;
const BAD_KEY: Setup = Setup("client_key must be a PKCS#8 PEM private key, RSA from 2048 bits or EC P-256");

enum Pair {
    Rsa(Box<RsaKeyPair>),
    Ec(Box<EcdsaKeyPair>),
}

/// The private key of the client.
pub struct Signer {
    pair: Pair,
    kid: Option<String>,
}

impl Signer {
    /// Reads a `PRIVATE KEY` PEM. An RSA key signs RS256, a P-256 key ES256.
    ///
    /// # Errors
    /// Not such a key.
    pub fn from_pem(pem: &str, kid: Option<String>) -> Result<Self, Setup> {
        let body = pem
            .trim()
            .strip_prefix("-----BEGIN PRIVATE KEY-----")
            .and_then(|rest| rest.strip_suffix("-----END PRIVATE KEY-----"))
            .ok_or(BAD_KEY)?;
        let body = Zeroizing::new(body.chars().filter(|c| !c.is_ascii_whitespace()).collect::<String>());
        let der = Zeroizing::new(STANDARD.decode(body.as_bytes()).map_err(|_| BAD_KEY)?);
        let pair = if let Ok(rsa) = RsaKeyPair::from_pkcs8(&der) {
            Pair::Rsa(Box::new(rsa))
        } else {
            let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der).map_err(|_| BAD_KEY)?;
            Pair::Ec(Box::new(ec))
        };
        Ok(Self { pair, kid })
    }

    /// Signs the claims into a compact token.
    ///
    /// # Errors
    /// The library could not sign.
    pub fn sign(&self, claims: &[u8]) -> Result<String, Setup> {
        let failed = Setup("signing with client_key failed");
        let alg = match self.pair {
            Pair::Rsa(_) => Alg::Rs256,
            Pair::Ec(_) => Alg::Es256,
        };
        let mut header = json!({"alg": alg.name(), "typ": "JWT"});
        if let Some(kid) = &self.kid {
            header["kid"] = json!(kid);
        }
        let mut token = URL_SAFE_NO_PAD.encode(header.to_string());
        token.push('.');
        token.push_str(&URL_SAFE_NO_PAD.encode(claims));
        let random = SystemRandom::new();
        let signature = match &self.pair {
            Pair::Rsa(key) => {
                let mut signature = vec![0; key.public_modulus_len()];
                key.sign(&RSA_PKCS1_SHA256, &random, token.as_bytes(), &mut signature).map_err(|_| failed)?;
                signature
            }
            Pair::Ec(key) => key.sign(&random, token.as_bytes()).map_err(|_| failed)?.as_ref().to_vec(),
        };
        token.push('.');
        token.push_str(&URL_SAFE_NO_PAD.encode(signature));
        Ok(token)
    }

    /// The `client_assertion` for the token endpoint: a new `jti` each time.
    ///
    /// # Errors
    /// No random bytes, or signing failed.
    pub fn assertion(&self, client_id: &str, token_endpoint: &str, now: u64) -> Result<String, Setup> {
        let mut id = [0; 16];
        fill(&mut id).map_err(|_| Setup("the system gave no random bytes"))?;
        let claims = json!({
            "iss": client_id, "sub": client_id, "aud": token_endpoint,
            "jti": URL_SAFE_NO_PAD.encode(id), "iat": now, "exp": now.saturating_add(LIFE),
        });
        self.sign(claims.to_string().as_bytes())
    }
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signer(hidden)")
    }
}
