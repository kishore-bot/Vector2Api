//! A whole key set, checked as one.

use std::collections::HashSet;
use std::fmt;

use crate::alg::{Alg, Algs};
use crate::error::Setup;
use crate::json;
use crate::jws::Token;
use crate::keys::jwk::Key;

/// The largest key set document.
pub(crate) const MAX_JWKS: usize = 256 * 1024;
const MAX_KEYS: usize = 64;
const BAD_SET: Setup = Setup("the provider's key set is not a JWKS document of at most 64 keys and 256 KiB");

/// The signing keys of one provider.
pub struct KeySet {
    keys: Vec<Key>,
}

impl KeySet {
    /// Reads a JWKS document. Keys of other use or kind are left out.
    ///
    /// # Errors
    /// Too large, too many keys, a broken key, two signing keys with one id, or no
    /// usable key at all.
    pub fn parse(bytes: &[u8]) -> Result<Self, Setup> {
        if bytes.len() > MAX_JWKS {
            return Err(BAD_SET);
        }
        let document = json::object(bytes).ok_or(BAD_SET)?;
        let list = document.get("keys").and_then(|keys| keys.as_array()).ok_or(BAD_SET)?;
        if list.len() > MAX_KEYS {
            return Err(BAD_SET);
        }
        let mut keys = Vec::with_capacity(list.len());
        let mut ids = HashSet::new();
        for item in list {
            let Some(key) = Key::read(item.as_object().ok_or(BAD_SET)?)? else {
                continue;
            };
            if let Some(kid) = &key.kid
                && !ids.insert(kid.clone())
            {
                return Err(Setup("the provider's key set has two signing keys with one id"));
            }
            keys.push(key);
        }
        if keys.is_empty() {
            return Err(Setup("the provider's key set has no usable signing key (RSA from 2048 bits, P-256, P-384 or Ed25519)"));
        }
        Ok(Self { keys })
    }

    /// Whether a key of this set can be named by the token.
    pub(crate) fn knows(&self, token: &Token<'_>) -> bool {
        self.pick(token.kid.as_deref(), token.alg).is_some()
    }

    /// The key with the id of the token. Without an id: the only key that fits the
    /// algorithm, if there is exactly one.
    fn pick(&self, kid: Option<&str>, alg: Alg) -> Option<&Key> {
        match kid {
            Some(kid) => self.keys.iter().find(|key| key.kid.as_deref() == Some(kid)),
            None => {
                let mut fitting = self.keys.iter().filter(|key| key.serves(alg));
                let first = fitting.next()?;
                fitting.next().is_none().then_some(first)
            }
        }
    }

    /// Whether the signature of the token is right, under an algorithm that both
    /// the settings (`allowed`) and the key allow.
    #[must_use]
    pub fn verifies(&self, token: &Token<'_>, allowed: Algs) -> bool {
        allowed.has(token.alg)
            && self
                .pick(token.kid.as_deref(), token.alg)
                .is_some_and(|key| key.verifies(token.alg, token.signed, &token.signature))
    }
}

impl fmt::Debug for KeySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeySet({} keys)", self.keys.len())
    }
}
