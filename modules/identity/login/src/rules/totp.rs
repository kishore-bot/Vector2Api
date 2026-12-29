//! TOTP as in RFC 6238: SHA-1, 6 digits, a step of 30 seconds, which is what
//! authenticator apps expect. Recovery codes stand in for a lost device.

use aws_lc_rs::hmac;

use crate::crypto;
use crate::fault::Fault;
use crate::secret::Secret;

pub(crate) const PERIOD: i64 = 30;
pub(crate) const DIGITS: usize = 6;
pub(crate) const SECRET_BYTES: usize = 20;
pub(crate) const RECOVERY_CODES: usize = 10;
/// One step before and after, for a clock that is a little wrong.
const DRIFT: i64 = 1;

/// The code of one step, as a number of `digits` digits.
pub(crate) fn code_at(secret: &[u8], step: i64, digits: u32) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let mac = hmac::sign(&key, &step.to_be_bytes());
    let mac = mac.as_ref();
    let at = usize::from(mac[mac.len() - 1] & 0x0f);
    let number = u32::from_be_bytes([mac[at], mac[at + 1], mac[at + 2], mac[at + 3]]) & 0x7fff_ffff;
    number % 10u32.pow(digits)
}

/// The step of this code, if it is newer than `after`, the last one used.
pub(crate) fn matching_step(secret: &[u8], code: &str, now: i64, after: i64) -> Option<i64> {
    if code.len() != DIGITS || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = now.div_euclid(PERIOD);
    let mut found = None;
    // Every step is computed, so the time says nothing about which one matched.
    for step in current - DRIFT..=current + DRIFT {
        let expected = format!("{:0width$}", code_at(secret, step, DIGITS as u32), width = DIGITS);
        if crypto::same(expected.as_bytes(), code.as_bytes()) && step > after {
            found = Some(step);
        }
    }
    found
}

/// Base32 (RFC 4648) without padding, as authenticator apps read it.
pub(crate) fn base32(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(LETTERS[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(LETTERS[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// For the QR code that an authenticator app reads.
pub(crate) fn uri(secret: &[u8], app: &str, username: &str) -> String {
    let (app, user) = (escape(app), escape(username));
    format!("otpauth://totp/{app}:{user}?secret={}&issuer={app}", base32(secret))
}

/// New recovery codes: shown once, stored as hashes.
pub(crate) fn recovery_codes() -> Result<Vec<Secret>, Fault> {
    (0..RECOVERY_CODES).map(|_| crypto::random_id::<8>().map(Secret::new)).collect()
}

/// What is stored for a recovery code of this user.
pub(crate) fn recovery_id(user: &str, code: &str) -> String {
    crypto::digest_hex(&format!("{user}:{}", code.trim().to_ascii_lowercase()))
}
