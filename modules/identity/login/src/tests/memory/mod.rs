//! A store in memory, for tests. Each operation is one step under one lock, after
//! a yield, so calls at the same moment interleave as they would with a database.

mod accounts;
mod factors;
mod keys;
mod signing;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::rules::lockout;
use crate::store::{Account, ApiKey, Ended, EndedSession, Once, Passkey, Session, SigningKey, Step, Store, StoreError, Totp};

/// The most rows of one table that one clean-up removes, as the database does.
pub(super) const BLOCK: usize = 500;

#[derive(Default)]
pub(super) struct Attempts {
    pub(super) failures: i64,
    pub(super) locked_until: i64,
    pub(super) updated: i64,
}

#[derive(Default)]
pub(super) struct Data {
    pub(super) accounts: HashMap<String, Account>,
    pub(super) sessions: HashMap<String, Session>,
    pub(super) keys: Vec<ApiKey>,
    pub(super) totp: HashMap<String, Totp>,
    pub(super) recovery: HashSet<(String, String)>,
    pub(super) passkeys: HashMap<String, Passkey>,
    pub(super) codes: HashMap<String, Once>,
    /// The table keeps them too, until the clean-up: their id stays taken.
    pub(super) used_codes: HashMap<String, Once>,
    pub(super) attempts: HashMap<String, Attempts>,
    pub(super) ended: HashMap<String, Ended>,
    pub(super) ended_sessions: HashMap<String, EndedSession>,
    pub(super) signing: Vec<SigningKey>,
}

impl Data {
    fn end(&mut self, user: &str, epoch: i64, until: i64) {
        self.ended.insert(user.to_owned(), Ended { user: user.to_owned(), epoch, until });
    }

    fn put_code(&mut self, code: &Once, most: i64, now: i64) -> bool {
        let same = |c: &&Once| c.user == code.user && c.purpose == code.purpose && c.expires > now;
        let room = (self.codes.values().filter(same).count() as i64) < most && !self.used_codes.contains_key(&code.id);
        if room {
            self.codes.insert(code.id.clone(), code.clone());
        }
        room
    }
}

#[derive(Default)]
pub(super) struct Memory {
    held: Mutex<Data>,
    /// Set: the ended accounts cannot be read.
    pub(super) ended_broken: AtomicBool,
}

impl Memory {
    pub(super) fn data(&self) -> MutexGuard<'_, Data> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn step<'a, T: 'a>(&'a self, work: impl FnOnce(&mut Data) -> T + 'a) -> Step<'a, T> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            Ok(work(&mut self.data()))
        })
    }

    /// A write that needs the account to be on and at this epoch, in one step.
    fn guarded<'a, T: 'a>(
        &'a self,
        user: &'a str,
        epoch: i64,
        work: impl FnOnce(&mut Data) -> T + 'a,
    ) -> Step<'a, T> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            let mut data = self.data();
            match data.accounts.get(user) {
                Some(a) if a.enabled && a.epoch == epoch => Ok(work(&mut data)),
                _ => Err(StoreError::Changed),
            }
        })
    }

    fn account_with<'a>(&'a self, id: &'a str, change: impl FnOnce(&mut Account) -> bool + 'a) -> Step<'a, bool> {
        self.step(move |d| d.accounts.get_mut(id).is_some_and(change))
    }
}

/// Removes at most [`BLOCK`] entries that are over.
fn block<V>(map: &mut HashMap<String, V>, over: impl Fn(&V) -> bool) {
    let ids: Vec<String> = map.iter().filter(|(_, v)| over(v)).map(|(k, _)| k.clone()).take(BLOCK).collect();
    for id in ids {
        map.remove(&id);
    }
}

impl Store for Memory {
    fn load(&self) -> Step<'_, ()> {
        self.step(|_| ())
    }

    fn clean(&self, now: i64) -> Step<'_, ()> {
        self.step(move |d| {
            block(&mut d.sessions, |s| s.expires <= now);
            block(&mut d.codes, |c| c.expires <= now);
            block(&mut d.ended, |e| e.until <= now);
            block(&mut d.ended_sessions, |e| e.until <= now);
        })
    }

    fn clean_attempts(&self, now: i64) -> Step<'_, ()> {
        self.step(move |d| d.attempts.retain(|_, a| now - a.updated <= lockout::FORGET))
    }
}

/// Whether the reading of the ended accounts is set to fail.
pub(super) fn broken(memory: &Memory) -> Result<(), StoreError> {
    match memory.ended_broken.load(Ordering::Relaxed) {
        true => Err(StoreError::Busy),
        false => Ok(()),
    }
}
