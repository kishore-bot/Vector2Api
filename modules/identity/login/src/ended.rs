//! The accounts whose sessions ended lately, and the single sessions that logged
//! out, in memory, so that `identity.verify/1` refuses their access tokens at
//! once. An entry is never lowered; it goes when no access token from before it
//! can live any more. So a read that fails, or an old one, never lets an ended
//! token in again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{PoisonError, RwLock};

use crate::store::{Store, StoreError};

/// How long an ended account or session is kept: the longest `access` that the
/// settings allow (not the one of today, which may have been longer before a
/// restart), and twice the difference of clocks that a token is allowed.
pub(crate) const KEEP: i64 = 86400 + 120;
const PART: i64 = 500;
/// Every entry is kept for `KEEP` from the moment it was made, so the new ones have
/// the latest `until`, and a read begins where the last whole one ended. This much
/// is read again, for clocks that differ and for commits that took their time.
const OVERLAP: i64 = 300;
/// More ended accounts, or more logged out sessions, than this at once are not
/// held, and the log says so. Each of the two has its own room.
const MOST: usize = 100_000;

#[derive(Default)]
pub(crate) struct EndedTable {
    /// User to (lowest good epoch, kept until).
    users: RwLock<HashMap<String, (i64, i64)>>,
    /// The `sid` of a logged out session to the time it is kept until.
    sessions: RwLock<HashMap<String, i64>>,
    /// The latest `until` that the last whole read of each found.
    users_read: AtomicI64,
    sessions_read: AtomicI64,
}

impl EndedTable {
    /// Whether a token of this epoch ended.
    pub(crate) fn refuses(&self, user: &str, epoch: i64) -> bool {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        users.get(user).is_some_and(|(good, _)| epoch < *good)
    }

    /// Whether the session of this `sid` logged out.
    pub(crate) fn refuses_session(&self, sid: &str) -> bool {
        self.sessions.read().unwrap_or_else(PoisonError::into_inner).contains_key(sid)
    }

    /// As a worker that has read nothing yet.
    #[cfg(test)]
    pub(crate) fn forget_all(&self) {
        self.users.write().unwrap_or_else(PoisonError::into_inner).clear();
        self.sessions.write().unwrap_or_else(PoisonError::into_inner).clear();
        self.users_read.store(0, Relaxed);
        self.sessions_read.store(0, Relaxed);
    }

    pub(crate) fn add(&self, user: &str, epoch: i64, until: i64) {
        let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
        put(&mut users, user, epoch, until);
    }

    pub(crate) fn add_session(&self, sid: &str, until: i64) {
        let mut sessions = self.sessions.write().unwrap_or_else(PoisonError::into_inner);
        sessions.insert(sid.to_owned(), until);
    }

    /// Takes in what the database holds, and drops what is over. Gives whether
    /// entries were left out.
    pub(crate) async fn renew(&self, store: &dyn Store, now: i64) -> Result<bool, StoreError> {
        drop_over(&self.users, |(_, until)| *until <= now);
        drop_over(&self.sessions, |until| *until <= now);
        let accounts = self.renew_accounts(store, now).await?;
        let sessions = self.renew_sessions(store, now).await?;
        Ok(accounts || sessions)
    }

    async fn renew_accounts(&self, store: &dyn Store, now: i64) -> Result<bool, StoreError> {
        let from = now.max(self.users_read.load(Relaxed) - OVERLAP);
        let mut after = String::new();
        let (mut read, mut newest) = (0, 0);
        loop {
            let part = store.ended_after(&after, from, PART).await?;
            {
                let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
                for ended in &part {
                    put(&mut users, &ended.user, ended.epoch, ended.until);
                    newest = newest.max(ended.until);
                }
            }
            read += part.len();
            match part.last() {
                Some(last) if part.len() as i64 == PART => after.clone_from(&last.user),
                _ => {
                    self.users_read.fetch_max(newest, Relaxed);
                    return Ok(false);
                }
            }
            if read >= MOST {
                return Ok(true);
            }
        }
    }

    async fn renew_sessions(&self, store: &dyn Store, now: i64) -> Result<bool, StoreError> {
        let from = now.max(self.sessions_read.load(Relaxed) - OVERLAP);
        let mut after = String::new();
        let (mut read, mut newest) = (0, 0);
        loop {
            let part = store.ended_sessions_after(&after, from, PART).await?;
            {
                let mut sessions = self.sessions.write().unwrap_or_else(PoisonError::into_inner);
                for ended in &part {
                    sessions.insert(ended.sid.clone(), ended.until);
                    newest = newest.max(ended.until);
                }
            }
            read += part.len();
            match part.last() {
                Some(last) if part.len() as i64 == PART => after.clone_from(&last.sid),
                _ => {
                    self.sessions_read.fetch_max(newest, Relaxed);
                    return Ok(false);
                }
            }
            if read >= MOST {
                return Ok(true);
            }
        }
    }
}

/// Looks through all entries under the read lock, so no check of a token waits
/// for that, and takes the write lock only to remove what is over.
fn drop_over<V>(map: &RwLock<HashMap<String, V>>, over: impl Fn(&V) -> bool) {
    let held = map.read().unwrap_or_else(PoisonError::into_inner);
    let gone: Vec<String> = held.iter().filter(|(_, value)| over(value)).map(|(key, _)| key.clone()).collect();
    drop(held);
    if gone.is_empty() {
        return;
    }
    let mut held = map.write().unwrap_or_else(PoisonError::into_inner);
    for key in gone {
        if held.get(&key).is_some_and(&over) {
            held.remove(&key);
        }
    }
}

fn put(users: &mut HashMap<String, (i64, i64)>, user: &str, epoch: i64, until: i64) {
    match users.get_mut(user) {
        Some((good, kept)) => {
            *good = (*good).max(epoch);
            *kept = (*kept).max(until);
        }
        None => {
            users.insert(user.to_owned(), (epoch, until));
        }
    }
}
