//! Encryption for `secrets.toml`: AES-256-GCM from `ring`, with a new random
//! nonce for every value.

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};

fn random<const N: usize>() -> PyResult<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| PyRuntimeError::new_err("the system gives no random numbers"))?;
    Ok(bytes)
}

fn cipher(key: &[u8]) -> PyResult<LessSafeKey> {
    let key = UnboundKey::new(&AES_256_GCM, key);
    key.map(LessSafeKey::new)
        .map_err(|_| PyValueError::new_err("a key has 32 bytes"))
}

#[pyfunction]
pub(crate) fn new_key() -> PyResult<[u8; 32]> {
    random()
}

/// The nonce, the encrypted text and its tag. `context` is not stored: the
/// value opens only with the same one, so it cannot be moved to another place.
#[pyfunction]
pub(crate) fn seal(key: &[u8], text: &str, context: &str) -> PyResult<Vec<u8>> {
    let nonce = random::<NONCE_LEN>()?;
    let mut data = text.as_bytes().to_vec();
    cipher(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(context),
            &mut data,
        )
        .map_err(|_| PyValueError::new_err("the text is too long"))?;
    Ok([&nonce[..], &data].concat())
}

/// `ValueError` for another key, another context or changed data.
#[pyfunction]
pub(crate) fn unseal(key: &[u8], sealed: &[u8], context: &str) -> PyResult<String> {
    let bad = || PyValueError::new_err("the key does not fit, or the data was changed");
    let cipher = cipher(key)?;
    let (nonce, data) = sealed.split_at_checked(NONCE_LEN).ok_or_else(bad)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| bad())?;
    let mut data = data.to_vec();
    let text = cipher
        .open_in_place(nonce, Aad::from(context), &mut data)
        .map_err(|_| bad())?;
    String::from_utf8(text.to_vec()).map_err(|_| bad())
}
