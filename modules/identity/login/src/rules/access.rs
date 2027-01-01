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
    /// From here on only in a token for another program (RFC 9068). There `permissions`
    /// is what the account AND the scope have, so a reader that knows only that name
    /// never gives too much.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) jti: Option<String>,
    /// With a space between the names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) scope: Option<String>,
    /// The most that the token may do, whatever a role gives the person.
    #[serde(rename = "v2_cap", default, skip_serializing_if = "Option::is_none")]
    pub(crate) cap: Option<Vec<String>>,
    /// All names of the account, for our own check: a role is found by its name.
    #[serde(rename = "v2_held", default, skip_serializing_if = "Option::is_none")]
    pub(crate) held: Option<Vec<String>>,
}

impl Claims {
    /// A token for another program has its cap. One with only a part of this is none of
    /// ours: it must never count as the session of the person.
    fn whole(&self) -> bool {
        let parts = [self.client_id.is_some(), self.cap.is_some(), self.held.is_some()];
        parts == [true; 3] || parts == [false; 3]
    }
}

/// The claims of an ID token (OpenID Connect Core, section 2).
#[derive(Serialize)]
struct PersonClaims<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_time: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
    tenant: &'a str,
    preferred_username: &'a str,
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
    /// For another program, and not for the person's own session.
    pub(crate) client: Option<Client<'a>>,
}

/// The program that gets the token, and what it may do at most.
#[derive(Clone, Copy)]
pub(crate) struct Client<'a> {
    pub(crate) id: &'a str,
    pub(crate) scope: &'a [String],
}

/// Who signed in, for an ID token.
pub(crate) struct Person<'a> {
    pub(crate) user: &'a str,
    pub(crate) tenant: &'a str,
    pub(crate) username: &'a str,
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
    let der = Zeroizing::new(STANDARD.decode(text.trim()).ok()?);
    Key::from_der(&der)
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
        let mut permissions = who.permissions.to_vec();
        let mut jti = None;
        if let Some(client) = who.client {
            permissions.retain(|name| client.scope.contains(name));
            jti = Some(crypto::random_id::<16>()?);
        }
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
            permissions,
            cnf: who.key.map(|jkt| Confirmation { jkt: jkt.into() }),
            client_id: who.client.map(|client| client.id.into()),
            jti,
            scope: who.client.map(|client| client.scope.join(" ")),
            cap: who.client.map(|client| client.scope.to_vec()),
            held: who.client.map(|_| who.permissions.to_vec()),
        };
        self.written("at+jwt", &claims, now)
    }

    /// An ID token: it says to `client` who signed in, and opens nothing here, because
    /// its `typ` is another one.
    pub(crate) fn sign_person(
        &self,
        who: &Person<'_>,
        client: &str,
        auth_time: Option<i64>,
        nonce: Option<&str>,
        now: i64,
        seconds: i64,
    ) -> Result<Secret, Fault> {
        let claims = PersonClaims {
            iss: &self.issuer,
            sub: who.user,
            aud: client,
            iat: now,
            exp: now + seconds,
            auth_time,
            nonce,
            tenant: who.tenant,
            preferred_username: who.username,
        };
        self.written("JWT", &claims, now)
    }

    fn written(&self, typ: &str, claims: &impl Serialize, now: i64) -> Result<Secret, Fault> {
        let ring = self.ring();
        let (kid, key) = ring.signing(now).ok_or_else(|| Fault::internal("there is no key that signs now"))?;
        let header = Header { alg: "ES256".into(), typ: typ.into(), kid: kid.to_owned() };
        let part = |bytes: serde_json::Result<Vec<u8>>| {
            bytes.map(|b| crypto::b64(&b)).map_err(|_| Fault::internal("a token could not be written"))
        };
        let signed = format!("{}.{}", part(serde_json::to_vec(&header))?, part(serde_json::to_vec(claims))?);
        let signature = key
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| Fault::internal("signing failed"))?;
        Ok(Secret::new(format!("{signed}.{}", crypto::b64(signature.as_ref()))))
    }

    /// The claims of a token of ours that counts now. `None` for every reason.
    #[cfg(test)]
    pub(crate) fn verify(&self, token: &str, now: i64) -> Option<Claims> {
        self.read(token, now).filter(|claims| claims.exp > now)
    }

    /// The claims of a token of ours, also when its time is over: the caller looks at `exp`.
    pub(crate) fn read(&self, token: &str, now: i64) -> Option<Claims> {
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
            && claims.whole()
            && claims.iat <= now + SKEW;
        good.then_some(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::Claims;

    /// A cap that got lost on the way must not make a full account of a program.
    #[test]
    fn a_part_of_the_claims_of_a_program_is_no_session() {
        let read = |more: &str| -> Claims {
            let text = r#"{"iss":"i","aud":"a","sub":"u","tenant":"t","epoch":0,"sid":"s","iat":0,"exp":9,"permissions":[]"#;
            serde_json::from_str(&format!("{text}{more}}}")).expect("claims")
        };
        assert!(read("").whole());
        assert!(read(r#","client_id":"phone","v2_cap":[],"v2_held":[]"#).whole());
        for part in [
            r#","client_id":"phone""#,
            r#","v2_cap":[]"#,
            r#","v2_held":["admin"]"#,
            r#","client_id":"phone","v2_held":["admin"]"#,
            r#","client_id":"phone","v2_cap":null,"v2_held":["admin"]"#,
        ] {
            assert!(!read(part).whole(), "{part}");
        }
    }
}
