//! Access tokens: JWTs signed with ES256. The algorithm is fixed; the header only
//! names one of our own two keys, and every other header is refused.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, UnparsedPublicKey,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto;
use crate::fault::Fault;
use crate::secret::Secret;

/// The `iss` of an app without `[login] issuer`.
pub(crate) const ISSUER: &str = "vector2-login";
const MOST_TOKEN: usize = 16 * 1024;
/// How far the clock of another machine may be ahead.
const SKEW: i64 = 60;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Claims {
    pub(crate) iss: String,
    pub(crate) aud: String,
    pub(crate) sub: String,
    pub(crate) tenant: String,
    /// The epoch of the account. A token without it is refused.
    pub(crate) epoch: i64,
    /// The public name of the session, never the id that a refresh token has.
    pub(crate) sid: String,
    pub(crate) iat: i64,
    pub(crate) exp: i64,
    pub(crate) permissions: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

struct Public {
    kid: String,
    point: Vec<u8>,
}

/// Who a new access token is for.
pub(crate) struct Subject<'a> {
    pub(crate) user: &'a str,
    pub(crate) tenant: &'a str,
    pub(crate) permissions: &'a [String],
    pub(crate) epoch: i64,
    pub(crate) sid: &'a str,
}

/// The signing key, and the public halves that still verify.
pub(crate) struct Signer {
    key: EcdsaKeyPair,
    current: Public,
    previous: Option<Public>,
    audience: String,
    issuer: String,
}

fn load(text: &str) -> Option<EcdsaKeyPair> {
    let pkcs8 = Zeroizing::new(STANDARD.decode(text.trim()).ok()?);
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8).ok()
}

fn public(key: &EcdsaKeyPair) -> Public {
    let point = key.public_key().as_ref().to_vec();
    let kid = crypto::hex(&crypto::sha256(&point)[..8]);
    Public { kid, point }
}

impl Signer {
    /// `(kid, point)` of every key that may have signed a token that still counts.
    pub(crate) fn published(&self) -> impl Iterator<Item = (&str, &[u8])> {
        // The same key twice would be two keys with one id, which a reader refuses.
        let old = self.previous.as_ref().filter(|old| old.kid != self.current.kid);
        let keys = [Some(&self.current), old].into_iter().flatten();
        keys.map(|key| (key.kid.as_str(), key.point.as_slice()))
    }
}

/// A new private key, PKCS#8 as base64.
pub(crate) fn new_key() -> Result<Secret, Fault> {
    let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map_err(|_| Fault::internal("no new signing key"))?;
    Ok(Secret::new(STANDARD.encode(document.as_ref())))
}

impl Signer {
    /// `Err` names the secret that is wrong, never its value.
    pub(crate) fn new(
        key: &Secret,
        previous: Option<&Secret>,
        audience: &str,
        issuer: Option<&str>,
    ) -> Result<Self, &'static str> {
        let key = load(key.expose()).ok_or("login.key")?;
        let previous = match previous {
            Some(old) => Some(public(&load(old.expose()).ok_or("login.previous")?)),
            None => None,
        };
        let issuer = issuer.unwrap_or(ISSUER).to_owned();
        Ok(Self { current: public(&key), key, previous, audience: audience.to_owned(), issuer })
    }

    pub(crate) fn sign(&self, who: &Subject<'_>, now: i64, seconds: i64) -> Result<Secret, Fault> {
        let header = Header { alg: "ES256".into(), typ: "at+jwt".into(), kid: self.current.kid.clone() };
        let claims = Claims {
            iss: self.issuer.clone(),
            aud: self.audience.clone(),
            sub: who.user.into(),
            tenant: who.tenant.into(),
            epoch: who.epoch,
            sid: who.sid.into(),
            iat: now,
            exp: now + seconds,
            permissions: who.permissions.to_vec(),
        };
        let part = |bytes: serde_json::Result<Vec<u8>>| {
            bytes.map(|b| crypto::b64(&b)).map_err(|_| Fault::internal("a token could not be written"))
        };
        let signed = format!("{}.{}", part(serde_json::to_vec(&header))?, part(serde_json::to_vec(&claims))?);
        let signature = self
            .key
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| Fault::internal("signing failed"))?;
        Ok(Secret::new(format!("{signed}.{}", crypto::b64(signature.as_ref()))))
    }

    /// The claims of a token of ours that counts now. `None` for every reason.
    pub(crate) fn verify(&self, token: &str, now: i64) -> Option<Claims> {
        if token.len() > MOST_TOKEN {
            return None;
        }
        let (signed, signature) = token.rsplit_once('.')?;
        let (header, claims) = signed.split_once('.')?;
        let header: Header = serde_json::from_slice(&crypto::unb64(header)?).ok()?;
        if header.alg != "ES256" || header.typ != "at+jwt" {
            return None;
        }
        let key = [Some(&self.current), self.previous.as_ref()]
            .into_iter()
            .flatten()
            .find(|key| key.kid == header.kid)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &key.point)
            .verify(signed.as_bytes(), &crypto::unb64(signature)?)
            .ok()?;
        let claims: Claims = serde_json::from_slice(&crypto::unb64(claims)?).ok()?;
        let good = claims.iss == self.issuer
            && claims.aud == self.audience
            && claims.exp > now
            && claims.iat <= now + SKEW;
        good.then_some(claims)
    }
}
