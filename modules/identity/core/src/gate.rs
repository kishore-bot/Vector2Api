//! The check as a whole: pick the provider, check the signature, check the claims.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value};

use crate::alg::Algs;
use crate::claims::{Identity, Policy};
use crate::error::Refusal;
use crate::json;
use crate::jws::Token;
use crate::keys::KeyStore;

/// The longest time an answer may be kept by who asked, so that a key that the
/// provider took away stops working soon.
const MAX_KEEP: u64 = 60;

/// The rules and keys for one kind of token of one provider.
pub struct Verifier {
    pub policy: Policy,
    pub algorithms: Algs,
    pub keys: Arc<KeyStore>,
}

/// An accepted token.
pub struct Verified {
    pub identity: Identity,
    /// Seconds since 1970 until when the answer may be kept: never past `exp`,
    /// never past the age limit of the keys.
    pub until: u64,
    /// All claims, for checks of the caller such as `nonce`.
    pub claims: Map<String, Value>,
}

impl Verifier {
    /// Verifies one token from memory. A token that names a key we do not have asks
    /// for a new load and is refused.
    ///
    /// # Errors
    /// `Unauthenticated` for every fault of the token; `Unavailable` without usable keys.
    pub fn verify(&self, token: &Token<'_>, now: u64) -> Result<Verified, Refusal> {
        // Refused before the keys: such a token never asks for a load.
        if !self.algorithms.has(token.alg) {
            return Err(Refusal::Unauthenticated);
        }
        let instant = Instant::now();
        let loaded = self.keys.current(instant)?;
        if !loaded.keys.knows(token) {
            self.keys.want();
            return Err(Refusal::Unauthenticated);
        }
        if !loaded.keys.verifies(token, self.algorithms) {
            return Err(Refusal::Unauthenticated);
        }
        let claims = json::object(token.unverified_payload()).ok_or(Refusal::Unauthenticated)?;
        let identity = self.policy.identity(&claims, now).ok_or_else(|| self.policy.why(&claims, now))?;
        let until = identity
            .expires
            .min(now.saturating_add(self.keys.seconds_left(&loaded, instant).min(MAX_KEEP)));
        Ok(Verified { identity, until, claims })
    }
}

impl fmt::Debug for Verified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Verified(until {}, claims hidden)", self.until)
    }
}

/// Several providers: the issuer of the token chooses.
#[derive(Default)]
pub struct Gate {
    verifiers: Vec<Verifier>,
}

impl Gate {
    #[must_use]
    pub fn new(verifiers: Vec<Verifier>) -> Self {
        Self { verifiers }
    }

    /// Reads the issuer from the not yet verified token, ONLY to choose the
    /// settings; the chosen verifier then checks it again, signed.
    ///
    /// # Errors
    /// As [`Verifier::verify`]; an issuer that is not configured is `Unauthenticated`.
    pub fn verify(&self, token: &[u8], now: u64) -> Result<Verified, Refusal> {
        let token = Token::parse(token).ok_or(Refusal::Unauthenticated)?;
        let claims = json::object(token.unverified_payload()).ok_or(Refusal::Unauthenticated)?;
        let issuer = claims.get("iss").and_then(Value::as_str).ok_or(Refusal::Unauthenticated)?;
        let verifier = self.verifiers.iter().find(|one| one.policy.issuer == issuer);
        verifier.ok_or(Refusal::Unauthenticated)?.verify(&token, now)
    }
}
