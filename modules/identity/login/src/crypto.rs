//! Random values, hashes and comparisons. All of it from `aws-lc-rs`.

use aws_lc_rs::{constant_time, digest, rand};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::fault::Fault;

/// `N` random bytes. No random numbers is a failure, never a weak value.
pub(crate) fn random<const N: usize>() -> Result<[u8; N], Fault> {
    let mut out = [0; N];
    rand::fill(&mut out).map_err(|_| Fault::internal("no random numbers"))?;
    Ok(out)
}

/// `N` random bytes as lowercase hex, for ids.
pub(crate) fn random_id<const N: usize>() -> Result<String, Fault> {
    Ok(hex(&random::<N>()?))
}

/// `N` random bytes as base64url, for tokens.
pub(crate) fn random_token<const N: usize>() -> Result<String, Fault> {
    Ok(b64(&random::<N>()?))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    out
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16);
    pairs.iter().map(|[a, b]| Some((digit(*a)? * 16 + digit(*b)?) as u8)).collect()
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Base64url without padding, as browsers and tokens use it.
pub(crate) fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, bytes).as_ref());
    out
}

/// What is stored for a token, a code or a key: its SHA-256 in hex.
pub(crate) fn digest_hex(text: &str) -> String {
    hex(&sha256(text.as_bytes()))
}

/// Compares in the same time wherever the difference is.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    constant_time::verify_slices_are_equal(a, b).is_ok()
}
