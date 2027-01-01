//! Exclusive write locks (RFC 4918, section 7), kept in memory: a lock ends when
//! its time passes, with UNLOCK, or when the process restarts. A lock covers one
//! file or folder, not what is below it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use super::{Answer, Request, xml};

const DEFAULT_SECONDS: u64 = 180;
const MOST_SECONDS: u64 = 3600;
/// Locks in all, and of one tenant.
const MOST: usize = 10_000;
const MOST_OF_TENANT: usize = 1000;

struct Held {
    token: String,
    ends: u64,
}

/// By `(tenant, path)`.
#[derive(Default)]
pub(crate) struct Locks(Mutex<HashMap<(String, String), Held>>);

fn holds(held: &Held, if_header: Option<&str>) -> bool {
    if_header.is_some_and(|header| header.contains(&format!("<{}>", held.token)))
}

/// Whether `name` is `key` or below it; every name is below the root "".
fn within(name: &str, key: &str) -> bool {
    key.is_empty() || name.strip_prefix(key).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Locks {
    fn map(&self, now: u64) -> std::sync::MutexGuard<'_, HashMap<(String, String), Held>> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.retain(|_, held| held.ends > now);
        map
    }

    /// Whether a lock on `key`, or with `tree` below it, keeps a write out.
    pub(crate) fn blocks(&self, tenant: &str, key: &str, if_header: Option<&str>, now: u64, tree: bool) -> bool {
        self.map(now).iter().any(|((of, name), held)| {
            of == tenant && (name == key || (tree && within(name, key))) && !holds(held, if_header)
        })
    }
}

impl Locks {
    /// Whether `token` is a lock on `key`, or with `tree` on something below it or a
    /// folder above it: a client that locked a folder sends its token with the files in it.
    pub(crate) fn has(&self, tenant: &str, key: &str, tree: bool, token: &str, now: u64) -> bool {
        self.map(now).iter().any(|((of, name), held)| {
            of == tenant && held.token == token && (name == key || (tree && (within(name, key) || within(key, name))))
        })
    }
}

/// The first value of `Timeout`, in seconds.
fn seconds(header: Option<&str>) -> u64 {
    let first = header.and_then(|header| header.split(',').next()).map_or("", str::trim);
    if first.eq_ignore_ascii_case("infinite") {
        return MOST_SECONDS;
    }
    let number = first.get(..7).filter(|start| start.eq_ignore_ascii_case("second-")).and_then(|_| first[7..].parse().ok());
    number.map_or(DEFAULT_SECONDS, |seconds: u64| seconds.min(MOST_SECONDS))
}

fn new_token() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(format!("opaquelocktoken:{hex}"))
}

/// A new lock, or a refresh when `If` holds the token of the lock that is there.
pub(crate) fn lock(locks: &Locks, tenant: &str, request: &Request, key: &str, now: u64) -> Answer {
    let time = seconds(request.timeout.as_deref());
    let mut map = locks.map(now);
    let place = (tenant.to_owned(), key.to_owned());
    let token = match map.get_mut(&place) {
        Some(held) if holds(held, request.if_header.as_deref()) => {
            held.ends = now + time;
            held.token.clone()
        }
        Some(_) => return Answer::text(423, "this resource is already locked"),
        None => {
            if map.len() >= MOST || map.keys().filter(|(of, _)| of == tenant).count() >= MOST_OF_TENANT {
                return Answer::text(503, "too many locks are held. Unlock some first");
            }
            let Some(token) = new_token() else {
                return Answer::text(503, "the system gave no random bytes");
            };
            map.insert(place, Held { token: token.clone(), ends: now + time });
            token
        }
    };
    let answer = Answer::xml(200, xml::lock(&token, time));
    answer.header("lock-token", format!("<{token}>"))
}

pub(crate) fn unlock(locks: &Locks, tenant: &str, request: &Request, key: &str, now: u64) -> Answer {
    let token = request.lock_token.as_deref().map(|token| token.trim().trim_start_matches('<').trim_end_matches('>'));
    let mut map = locks.map(now);
    let place = (tenant.to_owned(), key.to_owned());
    if token.is_some() && map.get(&place).map(|held| &*held.token) == token {
        map.remove(&place);
        return Answer::new(204);
    }
    Answer::text(409, "no lock on this resource has that token")
}
