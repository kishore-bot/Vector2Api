//! Access tokens: JWTs signed with ES256. The algorithm is fixed; the header only
//! names one of our own keys, and every other header is refused.

use std::sync::{Arc, PoisonError, RwLock};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto;
use crate::fault::Fault;
use crate::rules::ring::{Change, Key, Ring, SKEW};
use crate::secret::Secret;

/// The `iss` of an app without `[login] issuer`.
pub(crate) const ISSUER: &str = "vector2-login";
const MOST_TOKEN: usize = 16 * 1024;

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
    /// When the person logged in. A refresh keeps it (step-up, RFC 9470).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auth_time: Option<i64>,
    pub(crate) permissions: Vec<String>,
    /// The key that the token is bound to (RFC 7800, RFC 9449).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cnf: Option<Confirmation>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Confirmation {
    /// The thumbprint of the key (RFC 7638).
    pub(crate) jkt: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

/// Who a new access token is for.
pub(crate) struct Subject<'a> {
    pub(crate) user: &'a str,
    pub(crate) tenant: &'a str,
    pub(crate) permissions: &'a [String],
    pub(crate) epoch: i64,
    pub(crate) sid: &'a str,
    pub(crate) authenticated: Option<i64>,
    pub(crate) key: Option<&'a str>,
}

/// The keys of the settings, and the ring over them and the changes.
pub(crate) struct Signer {
    settings: Vec<Arc<Key>>,
    ring: RwLock<Arc<Ring>>,
    access: i64,
    audience: String,
    issuer: String,
}

fn load(text: &str) -> Option<Key> {
    let pkcs8 = Zeroizing::new(STANDARD.decode(text.trim()).ok()?);
    Key::from_pkcs8(&pkcs8)
}

/// The bytes of a secret that holds a key.
pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text.trim()).ok()
}

/// A new private key, PKCS#8 as base64.
pub(crate) fn new_key() -> Result<Secret, Fault> {
    let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map_err(|_| Fault::internal("no new signing key"))?;
    Ok(Secret::new(STANDARD.encode(document.as_ref())))
}

impl Signer {
    /// `Err` names the secret that is wrong, never its value. `access`: the life
    /// of a token in seconds.
    pub(crate) fn new(
        key: &Secret,
        previous: Option<&Secret>,
        access: i64,
        audience: &str,
        issuer: Option<&str>,
    ) -> Result<Self, &'static str> {
        let mut settings = vec![Arc::new(load(key.expose()).ok_or("login.key")?)];
        if let Some(old) = previous {
            settings.push(Arc::new(load(old.expose()).ok_or("login.previous")?.public_only()));
        }
        let ring = RwLock::new(Arc::new(Ring::new(&settings, &[], access)));
        let issuer = issuer.unwrap_or(ISSUER).to_owned();
        Ok(Self { settings, ring, access, audience: audience.to_owned(), issuer })
    }

    /// Takes the changes of the key, by generation.
    pub(crate) fn rotated(&self, changes: &[Change]) {
        let next = Arc::new(Ring::new(&self.settings, changes, self.access));
        *self.ring.write().unwrap_or_else(PoisonError::into_inner) = next;
    }

    pub(crate) fn ring(&self) -> Arc<Ring> {
        self.ring.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn sign(&self, who: &Subject<'_>, now: i64, seconds: i64) -> Result<Secret, Fault> {
        let ring = self.ring();
        let (kid, key) = ring.signing(now).ok_or_else(|| Fault::internal("there is no key that signs now"))?;
        let header = Header { alg: "ES256".into(), typ: "at+jwt".into(), kid: kid.to_owned() };
        let claims = Claims {
            iss: self.issuer.clone(),
            aud: self.audience.clone(),
            sub: who.user.into(),
            tenant: who.tenant.into(),
            epoch: who.epoch,
            sid: who.sid.into(),
            iat: now,
            exp: now + seconds,
            auth_time: who.authenticated,
            permissions: who.permissions.to_vec(),
            cnf: who.key.map(|jkt| Confirmation { jkt: jkt.into() }),
        };
        let part = |bytes: serde_json::Result<Vec<u8>>| {
            bytes.map(|b| crypto::b64(&b)).map_err(|_| Fault::internal("a token could not be written"))
        };
        let signed = format!("{}.{}", part(serde_json::to_vec(&header))?, part(serde_json::to_vec(&claims))?);
        let signature = key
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
        let ring = self.ring();
        let key = ring.checking(&header.kid, now)?;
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
