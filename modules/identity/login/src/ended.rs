//! The accounts whose sessions ended lately, in memory, so that
//! `identity.verify/1` refuses their access tokens at once. An entry is never
//! lowered; it goes when no access token from before it can live any more. So a
//! read that fails, or an old one, never lets an ended token in again.

use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};

use crate::store::{Store, StoreError};

/// How long an ended account is kept: the longest `access` that the settings
/// allow (not the one of today, which may have been longer before a restart),
/// and twice the difference of clocks that a token is allowed.
pub(crate) const KEEP: i64 = 86400 + 120;
const PART: i64 = 500;
/// More ended accounts than this at once are not held, and the log says so.
const MOST: usize = 100_000;

#[derive(Default)]
pub(crate) struct EndedTable {
    /// User to (lowest good epoch, kept until).
    users: RwLock<HashMap<String, (i64, i64)>>,
}

impl EndedTable {
    /// Whether a token of this epoch ended.
    pub(crate) fn refuses(&self, user: &str, epoch: i64) -> bool {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        users.get(user).is_some_and(|(good, _)| epoch < *good)
    }

    /// As a worker that has read nothing yet.
    #[cfg(test)]
    pub(crate) fn forget_all(&self) {
        self.users.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub(crate) fn add(&self, user: &str, epoch: i64, until: i64) {
        let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
        put(&mut users, user, epoch, until);
    }

    /// Looks through all entries under the read lock, so no check of a token
    /// waits for that, and takes the write lock only to remove what is over.
    fn drop_over(&self, now: i64) {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        let over: Vec<String> =
            users.iter().filter(|(_, (_, until))| *until <= now).map(|(user, _)| user.clone()).collect();
        drop(users);
        if over.is_empty() {
            return;
        }
        let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
        for user in over {
            if users.get(&user).is_some_and(|(_, until)| *until <= now) {
                users.remove(&user);
            }
        }
    }

    /// Takes in what the database holds, and drops what is over. Gives whether
    /// entries were left out.
    pub(crate) async fn renew(&self, store: &dyn Store, now: i64) -> Result<bool, StoreError> {
        self.drop_over(now);
        let mut after = String::new();
        let mut read = 0;
        loop {
            let part = store.ended_after(&after, now, PART).await?;
            {
                let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
                for ended in &part {
                    put(&mut users, &ended.user, ended.epoch, ended.until);
                }
            }
            read += part.len();
            match part.last() {
                Some(last) if part.len() as i64 == PART => after.clone_from(&last.user),
                _ => return Ok(false),
            }
            if read >= MOST {
                return Ok(true);
            }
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
