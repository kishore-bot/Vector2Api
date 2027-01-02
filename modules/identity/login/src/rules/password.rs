//! Password rules and hashes. New hashes are argon2id; the scrypt hashes of
//! 1.0.0 are still read, and `rehash` says that a new one is due.
//!
//! Everything here is slow on purpose: run it on a blocking thread.

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use unicode_normalization::UnicodeNormalization as _;
use zeroize::Zeroizing;

use crate::crypto;
use crate::fault::Fault;

pub(crate) const MIN_CHARS: usize = 12;
pub(crate) const MAX_BYTES: usize = 1024;
/// The least memory and rounds; settings can only raise them.
pub(crate) const MEMORY_KIB: u32 = 19 * 1024;
pub(crate) const ROUNDS: u32 = 2;
/// The most a stored hash may ask for, so a damaged row cannot stop the server.
const MOST_MEMORY_KIB: u32 = 1024 * 1024;
const MOST_ROUNDS: u32 = 10;
const SALT: usize = 16;
const KEY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cost {
    pub(crate) memory_kib: u32,
    pub(crate) rounds: u32,
}

/// The result of a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Checked {
    pub(crate) matches: bool,
    /// The stored hash is older or cheaper than a new one would be.
    pub(crate) rehash: bool,
}

const NO: Checked = Checked { matches: false, rehash: false };

/// The rules for a new password. The text is not kept and not named.
pub(crate) fn check_policy(password: &str) -> Result<(), Fault> {
    if password.len() > MAX_BYTES {
        return Err(Fault::invalid(format!("password is longer than {MAX_BYTES} bytes")));
    }
    if password.nfkc().count() < MIN_CHARS {
        return Err(Fault::invalid(format!("password needs at least {MIN_CHARS} characters")));
    }
    Ok(())
}

fn normal(password: &str) -> Zeroizing<String> {
    Zeroizing::new(password.nfkc().collect())
}

fn argon(password: &[u8], salt: &[u8], cost: Cost, lanes: u32, out: &mut [u8]) -> Option<()> {
    let params = Params::new(cost.memory_kib, cost.rounds, lanes, Some(out.len())).ok()?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(password, salt, out).ok()
}

/// A new hash: `$argon2id$v=19$m=..,t=..,p=1$salt$hash`.
pub(crate) fn hash(password: &str, cost: Cost) -> Result<String, Fault> {
    let salt = crypto::random::<SALT>()?;
    let mut key = Zeroizing::new([0; KEY]);
    argon(normal(password).as_bytes(), &salt, cost, 1, key.as_mut_slice())
        .ok_or_else(|| Fault::internal("the password hash could not be made"))?;
    Ok(format!(
        "$argon2id$v=19$m={},t={},p=1${}${}",
        cost.memory_kib,
        cost.rounds,
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(*key),
    ))
}

/// Whether `stored` was made with exactly the cost of a new hash.
pub(crate) fn of_today(stored: &str, cost: Cost) -> bool {
    stored.starts_with(&format!("$argon2id$v=19$m={},t={},p=1$", cost.memory_kib, cost.rounds))
}

/// Whether `password` is the one of `stored`. A damaged or too expensive hash is no.
pub(crate) fn check(password: &str, stored: &str, cost: Cost) -> Checked {
    if password.len() > MAX_BYTES {
        return NO;
    }
    let password = normal(password);
    if let Some(rest) = stored.strip_prefix("$argon2id$v=19$") {
        check_argon(password.as_bytes(), rest, cost).unwrap_or(NO)
    } else if let Some(rest) = stored.strip_prefix("scrypt$") {
        check_scrypt(password.as_bytes(), rest).unwrap_or(NO)
    } else {
        NO
    }
}

fn check_argon(password: &[u8], rest: &str, cost: Cost) -> Option<Checked> {
    let mut parts = rest.split('$');
    let (settings, salt, key) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let mut numbers = settings.split(',');
    let mut number = |name: &str| numbers.next()?.strip_prefix(name)?.parse::<u32>().ok();
    let (memory, rounds, lanes) = (number("m=")?, number("t=")?, number("p=")?);
    if memory > MOST_MEMORY_KIB || rounds > MOST_ROUNDS || !(1..=4).contains(&lanes) {
        return None;
    }
    let salt = STANDARD_NO_PAD.decode(salt).ok().filter(|s| (8..=64).contains(&s.len()))?;
    let key = STANDARD_NO_PAD.decode(key).ok().filter(|k| (16..=64).contains(&k.len()))?;
    let mut found = Zeroizing::new(vec![0; key.len()]);
    argon(password, &salt, Cost { memory_kib: memory, rounds }, lanes, &mut found)?;
    let rehash = memory < cost.memory_kib || rounds < cost.rounds || key.len() < KEY;
    Some(Checked { matches: crypto::same(&found, &key), rehash })
}

/// `scrypt$n$r$p$salt$key` of 1.0.0.
fn check_scrypt(password: &[u8], rest: &str) -> Option<Checked> {
    let parts: Vec<&str> = rest.split('$').collect();
    let [n, r, p, salt, key] = parts[..] else {
        return None;
    };
    let (n, r, p): (u32, u32, u32) = (n.parse().ok()?, r.parse().ok()?, p.parse().ok()?);
    let cost_ok = n > 1 && n <= 1 << 17 && n.is_power_of_two() && (1..=32).contains(&r) && (1..=4).contains(&p);
    // The memory limit of 1.0.0.
    if !cost_ok || 128 * u64::from(n) * u64::from(r) > 64 * 1024 * 1024 {
        return None;
    }
    let salt = STANDARD.decode(salt).ok().filter(|s| s.len() == SALT)?;
    let key = STANDARD.decode(key).ok().filter(|k| k.len() == KEY)?;
    let params = scrypt::Params::new(n.trailing_zeros() as u8, r, p).ok()?;
    let mut found = Zeroizing::new([0; KEY]);
    scrypt::scrypt(password, &salt, &params, found.as_mut_slice()).ok()?;
    Some(Checked { matches: crypto::same(found.as_slice(), &key), rehash: true })
}
