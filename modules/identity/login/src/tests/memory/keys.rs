//! The lock and the API keys in memory.

use super::{Attempts, Memory};
use crate::rules::lockout::{self, Policy};
use crate::store::{ApiKey, KeyStore, Step};

impl KeyStore for Memory {
    fn attempt<'a>(&'a self, key: &'a str, policy: Policy, now: i64) -> Step<'a, bool> {
        self.step(move |d| {
            let record = d.attempts.entry(key.to_owned()).or_default();
            if now - record.updated > lockout::FORGET {
                *record = Attempts { updated: now, ..Attempts::default() };
            }
            if record.locked_until > now {
                return false;
            }
            record.failures += 1;
            let delay = lockout::delay(policy, record.failures);
            if delay > 0 {
                record.locked_until = now + delay;
            }
            true
        })
    }

    fn refund<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        self.step(move |d| {
            if let Some(record) = d.attempts.get_mut(key).filter(|r| r.failures > 0) {
                record.failures -= 1;
                record.locked_until = 0;
            }
        })
    }

    fn forget<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        self.step(move |d| {
            d.attempts.remove(key);
        })
    }

    fn add_key<'a>(&'a self, key: &'a ApiKey, epoch: i64, most: i64) -> Step<'a, bool> {
        self.guarded(&key.user, epoch, move |d| {
            let room = (d.keys.iter().filter(|k| k.user == key.user).count() as i64) < most;
            if room {
                d.keys.push(key.clone());
            }
            room
        })
    }

    fn keys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<ApiKey>> {
        self.step(move |d| d.keys.iter().filter(|k| k.user == user).cloned().collect())
    }

    fn remove_key<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| {
            let before = d.keys.len();
            d.keys.retain(|k| k.id != id || k.user != user);
            d.keys.len() < before
        })
    }

    fn remove_keys<'a>(&'a self, user: &'a str) -> Step<'a, i64> {
        self.step(move |d| {
            let before = d.keys.len();
            d.keys.retain(|k| k.user != user);
            (before - d.keys.len()) as i64
        })
    }

    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>> {
        self.step(move |d| {
            let mut found: Vec<ApiKey> = d.keys.iter().filter(|k| k.id.as_str() > after).cloned().collect();
            found.sort_by(|a, b| a.id.cmp(&b.id));
            found.truncate(most as usize);
            found
        })
    }
}
