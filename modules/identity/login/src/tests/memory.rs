//! A store in memory, for tests. Each operation is one step under one lock, after
//! a yield, so calls at the same moment interleave as they would with a database.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::rules::lockout::{self, Policy};
use crate::store::{Account, Added, ApiKey, Once, Passkey, Session, Step, Store, Totp};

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
    pub(super) attempts: HashMap<String, Attempts>,
}

#[derive(Default)]
pub(super) struct Memory(Mutex<Data>);

impl Memory {
    pub(super) fn data(&self) -> MutexGuard<'_, Data> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn step<'a, T: 'a>(&'a self, work: impl FnOnce(&mut Data) -> T + 'a) -> Step<'a, T> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            Ok(work(&mut self.data()))
        })
    }

    fn account_with<'a>(&'a self, id: &'a str, change: impl FnOnce(&mut Account) -> bool + 'a) -> Step<'a, bool> {
        self.step(move |d| d.accounts.get_mut(id).is_some_and(change))
    }
}

impl Store for Memory {
    fn load(&self) -> Step<'_, ()> {
        self.step(|_| ())
    }

    fn add_account<'a>(&'a self, account: &'a Account) -> Step<'a, bool> {
        self.step(move |d| {
            let free = !d.accounts.values().any(|a| a.username == account.username);
            if free {
                d.accounts.insert(account.id.clone(), account.clone());
            }
            free
        })
    }

    fn account_by_name<'a>(&'a self, name: &'a str) -> Step<'a, Option<Account>> {
        self.step(move |d| d.accounts.values().find(|a| a.username == name).cloned())
    }

    fn account<'a>(&'a self, id: &'a str) -> Step<'a, Option<Account>> {
        self.step(move |d| d.accounts.get(id).cloned())
    }

    fn accounts<'a>(&'a self, ids: &'a [String]) -> Step<'a, Vec<Account>> {
        self.step(move |d| ids.iter().filter_map(|id| d.accounts.get(id).cloned()).collect())
    }

    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.epoch == epoch;
            if same {
                a.password = password.to_owned();
                a.epoch += 1;
            }
            same
        })
    }

    fn rehash<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.password == old;
            if same {
                a.password = new.to_owned();
            }
            same
        })
    }

    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.epoch == epoch;
            a.epoch += i64::from(same);
            same
        })
    }

    fn set_known<'a>(&'a self, id: &'a str, old: &'a [String], new: &'a [String]) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.known == old;
            if same {
                a.known = new.to_vec();
            }
            same
        })
    }

    fn set_confirmed<'a>(&'a self, id: &'a str) -> Step<'a, bool> {
        self.account_with(id, |a| {
            a.confirmed = true;
            true
        })
    }

    fn set_permissions<'a>(&'a self, tenant: &'a str, id: &'a str, permissions: &'a [String]) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.tenant == tenant;
            if same {
                a.permissions = permissions.to_vec();
            }
            same
        })
    }

    fn set_enabled<'a>(&'a self, tenant: &'a str, id: &'a str, enabled: bool) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.tenant == tenant;
            if same {
                a.enabled = enabled;
                a.epoch += i64::from(!enabled);
            }
            same
        })
    }

    fn delete_account<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| {
            let found = d.accounts.get(id).is_some_and(|a| a.tenant == tenant);
            if found {
                d.accounts.remove(id);
                d.sessions.retain(|_, s| s.user != id);
                d.keys.retain(|k| k.user != id);
                d.totp.remove(id);
                d.recovery.retain(|(user, _)| user != id);
                d.passkeys.retain(|_, p| p.user != id);
                d.codes.retain(|_, c| c.user != id);
            }
            found
        })
    }

    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()> {
        self.step(move |d| {
            d.sessions.insert(session.id.clone(), session.clone());
        })
    }

    fn rotate_session<'a>(
        &'a self,
        id: &'a str,
        old: &'a str,
        new: &'a str,
        now: i64,
    ) -> Step<'a, Option<(String, i64)>> {
        self.step(move |d| {
            let session = d.sessions.get_mut(id).filter(|s| s.digest == old && s.expires > now)?;
            session.digest = new.to_owned();
            Some((session.user.clone(), session.epoch))
        })
    }

    fn end_session<'a>(&'a self, id: &'a str) -> Step<'a, ()> {
        self.step(move |d| {
            d.sessions.remove(id);
        })
    }

    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()> {
        self.step(move |d| d.sessions.retain(|_, s| s.user != user || s.expires > now))
    }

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

    fn add_key<'a>(&'a self, key: &'a ApiKey, most: i64) -> Step<'a, bool> {
        self.step(move |d| {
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

    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>> {
        self.step(move |d| {
            let mut found: Vec<ApiKey> = d.keys.iter().filter(|k| k.id.as_str() > after).cloned().collect();
            found.sort_by(|a, b| a.id.cmp(&b.id));
            found.truncate(most as usize);
            found
        })
    }

    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>> {
        self.step(move |d| d.totp.get(user).cloned())
    }

    fn start_totp<'a>(&'a self, user: &'a str, sealed: &'a str) -> Step<'a, bool> {
        self.step(move |d| {
            let new = Totp { sealed: sealed.to_owned(), enabled: false, last_step: 0 };
            if d.totp.get(user).is_some_and(|row| row.enabled) {
                return false;
            }
            d.totp.insert(user.to_owned(), new);
            true
        })
    }

    fn enable_totp<'a>(
        &'a self,
        user: &'a str,
        sealed: &'a str,
        step: i64,
        recovery: &'a [String],
    ) -> Step<'a, bool> {
        self.step(move |d| {
            let Some(row) = d.totp.get_mut(user).filter(|r| !r.enabled && r.sealed == sealed) else {
                return false;
            };
            row.enabled = true;
            row.last_step = step;
            d.recovery.retain(|(u, _)| u != user);
            d.recovery.extend(recovery.iter().map(|id| (user.to_owned(), id.clone())));
            true
        })
    }

    fn use_totp_step<'a>(&'a self, user: &'a str, step: i64) -> Step<'a, bool> {
        self.step(move |d| match d.totp.get_mut(user) {
            Some(row) if row.enabled && row.last_step < step => {
                row.last_step = step;
                true
            }
            _ => false,
        })
    }

    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| d.recovery.remove(&(user.to_owned(), id.to_owned())))
    }

    fn remove_totp<'a>(&'a self, user: &'a str) -> Step<'a, ()> {
        self.step(move |d| {
            d.totp.remove(user);
            d.recovery.retain(|(u, _)| u != user);
        })
    }

    fn add_code<'a>(&'a self, code: &'a Once, most: i64, now: i64) -> Step<'a, bool> {
        self.step(move |d| {
            d.codes.retain(|_, c| c.expires > now);
            let live = d.codes.values().filter(|c| c.user == code.user && c.purpose == code.purpose).count();
            let room = (live as i64) < most;
            if room {
                d.codes.insert(code.id.clone(), code.clone());
            }
            room
        })
    }

    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>> {
        self.step(move |d| d.codes.remove(id).filter(|c| c.expires > now))
    }

    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, most: i64) -> Step<'a, Added> {
        self.step(move |d| {
            if d.passkeys.contains_key(&passkey.id) {
                return Added::Taken;
            }
            if d.passkeys.values().filter(|p| p.user == passkey.user).count() as i64 >= most {
                return Added::Full;
            }
            d.passkeys.insert(passkey.id.clone(), passkey.clone());
            Added::Yes
        })
    }

    fn passkey<'a>(&'a self, id: &'a str) -> Step<'a, Option<Passkey>> {
        self.step(move |d| d.passkeys.get(id).cloned())
    }

    fn passkeys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<Passkey>> {
        self.step(move |d| d.passkeys.values().filter(|p| p.user == user).cloned().collect())
    }

    fn raise_counter<'a>(&'a self, id: &'a str, old: i64, new: i64) -> Step<'a, bool> {
        self.step(move |d| match d.passkeys.get_mut(id) {
            Some(passkey) if passkey.counter == old => {
                passkey.counter = new;
                true
            }
            _ => false,
        })
    }

    fn remove_passkey<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| {
            let found = d.passkeys.get(id).is_some_and(|p| p.user == user);
            if found {
                d.passkeys.remove(id);
            }
            found
        })
    }

    fn clean(&self, now: i64) -> Step<'_, ()> {
        self.step(move |d| d.attempts.retain(|_, a| now - a.updated <= lockout::FORGET))
    }
}
