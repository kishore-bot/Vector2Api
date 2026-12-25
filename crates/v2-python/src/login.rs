//! What the ready login needs from Rust: signing its access tokens, the table
//! of API keys, and checking the signature of a passkey.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{self, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use v2_core::{Identity, IdentityAuthenticator, MAX_PERMISSIONS, valid_permission};

use crate::jwt::Verifier;

/// What every API key starts with.
const PREFIX: &[u8] = b"vk_";
const MAX_API_KEY: usize = 128;

const BAD_KEY: &str = "the signing key is not a P-256 private key in PKCS#8 form";

/// An ES256 private key.
#[pyclass(module = "vector2._native", frozen)]
pub(crate) struct SigningKey(EcdsaKeyPair);

#[pymethods]
impl SigningKey {
    #[new]
    fn new(pkcs8: &[u8]) -> PyResult<Self> {
        let random = SystemRandom::new();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &random)
            .map(Self)
            .map_err(|_| PyValueError::new_err(BAD_KEY))
    }

    /// A new private key in PKCS#8 form.
    #[staticmethod]
    fn generate(py: Python<'_>) -> PyResult<Bound<'_, PyBytes>> {
        let random = SystemRandom::new();
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random)
            .map_err(|_| PyValueError::new_err("no random numbers"))?;
        Ok(PyBytes::new(py, document.as_ref()))
    }

    /// The signature, as the two 32 byte numbers that a JWT holds.
    fn sign<'py>(&self, py: Python<'py>, message: &[u8]) -> PyResult<Bound<'py, PyBytes>> {
        let signature = self
            .0
            .sign(&SystemRandom::new(), message)
            .map_err(|_| PyValueError::new_err("signing failed"))?;
        Ok(PyBytes::new(py, signature.as_ref()))
    }

    /// The public key as an uncompressed point of 65 bytes.
    fn public<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, self.0.public_key().as_ref())
    }
}

/// Whether a passkey signed this message. `algorithm` is the COSE number:
/// -7 for ES256 with a 65 byte point, -8 for Ed25519 with a 32 byte key.
#[pyfunction]
pub(crate) fn verify_signature(
    algorithm: i32,
    public_key: &[u8],
    message: &[u8],
    signature: &[u8],
) -> bool {
    let algorithm: &dyn signature::VerificationAlgorithm = match algorithm {
        -7 => &signature::ECDSA_P256_SHA256_ASN1,
        -8 => &signature::ED25519,
        _ => return false,
    };
    signature::UnparsedPublicKey::new(algorithm, public_key)
        .verify(message, signature)
        .is_ok()
}

struct Entry {
    tenant: String,
    user: String,
    /// The names in the owner's token.
    claimed: Vec<String>,
    /// What the key may do, at most.
    cap: Vec<String>,
    /// Seconds since 1970. 0: it does not expire.
    expires: u64,
}

struct State {
    keys: HashMap<[u8; 32], Entry>,
    until: Instant,
}

struct Table(RwLock<State>);

struct WithKeys {
    jwt: Arc<Verifier>,
    table: Arc<Table>,
}

fn hash(token: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest(&SHA256, token).as_ref());
    out
}

impl IdentityAuthenticator for WithKeys {
    fn verify(&self, token: &[u8]) -> Option<Identity> {
        if !token.starts_with(PREFIX) {
            return self.jwt.verify(token);
        }
        if token.len() > MAX_API_KEY {
            return None;
        }
        // The lookup is by a hash of the whole key, so its timing says nothing about the key.
        let state = self.table.0.read().unwrap_or_else(PoisonError::into_inner);
        if Instant::now() >= state.until {
            return None;
        }
        let entry = state.keys.get(&hash(token))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        (entry.expires == 0 || entry.expires > now).then(|| Identity {
            tenant: entry.tenant.clone(),
            user_id: entry.user.clone(),
            permissions: entry.claimed.clone(),
            cap: Some(entry.cap.clone()),
        })
    }

    fn unknown(&self, token: &[u8]) -> bool {
        let state = self.table.0.read().unwrap_or_else(PoisonError::into_inner);
        token.starts_with(PREFIX) && Instant::now() >= state.until
    }
}

/// The API keys as Python fills them in, stored by the hash of each key.
/// Refuses every key until the first `replace`.
#[pyclass(module = "vector2._native", frozen)]
pub(crate) struct ApiKeys(Arc<Table>);

impl ApiKeys {
    pub(crate) fn with(&self, jwt: Arc<Verifier>) -> Arc<dyn IdentityAuthenticator> {
        Arc::new(WithKeys {
            jwt,
            table: self.0.clone(),
        })
    }
}

/// (hex hash, tenant, user, claimed, cap, expires)
type Row = (String, String, String, Vec<String>, Vec<String>, u64);

#[pymethods]
impl ApiKeys {
    #[new]
    fn new() -> Self {
        Self(Arc::new(Table(RwLock::new(State {
            keys: HashMap::new(),
            until: Instant::now(),
        }))))
    }

    /// Uses these keys from now on, for at most `fresh` seconds.
    fn replace(&self, rows: Vec<Row>, fresh: f64) -> PyResult<()> {
        let until = deadline(fresh)?;
        let mut keys = HashMap::with_capacity(rows.len());
        for (hex, tenant, user, claimed, cap, expires) in rows {
            let mut key = [0; 32];
            let pairs = hex.as_bytes().as_chunks::<2>().0;
            let good = hex.len() == 64
                && claimed.len() <= MAX_PERMISSIONS
                && claimed
                    .iter()
                    .chain(&cap)
                    .all(|name| valid_permission(name))
                && key.iter_mut().zip(pairs).all(|(byte, pair)| {
                    std::str::from_utf8(pair)
                        .ok()
                        .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                        .map(|found| *byte = found)
                        .is_some()
                });
            if !good {
                return Err(PyValueError::new_err("an API key row is damaged"));
            }
            let entry = Entry {
                tenant,
                user,
                claimed,
                cap,
                expires,
            };
            keys.insert(key, entry);
        }
        let mut state = self.0.0.write().unwrap_or_else(PoisonError::into_inner);
        *state = State { keys, until };
        Ok(())
    }

    /// The keys did not change: they count for another `fresh` seconds.
    fn keep(&self, fresh: f64) -> PyResult<()> {
        let until = deadline(fresh)?;
        self.0
            .0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .until = until;
        Ok(())
    }
}

fn deadline(fresh: f64) -> PyResult<Instant> {
    Duration::try_from_secs_f64(fresh)
        .map(|fresh| Instant::now() + fresh)
        .map_err(|_| PyValueError::new_err("the seconds must be 0 or more"))
}
