//! Accounts and sessions in memory.

use super::{Memory, broken};
use crate::members::Memberships;
use crate::store::{Account, AccountStore, Cleared, Ended, EndedSession, Reset, Rotated, Session, Step, Stopped};

impl AccountStore for Memory {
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

    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str, until: i64) -> Step<'a, bool> {
        self.step(move |d| {
            let Some(a) = d.accounts.get_mut(id).filter(|a| a.epoch == epoch) else {
                return false;
            };
            a.password = password.to_owned();
            a.epoch += 1;
            let next = a.epoch;
            d.end(id, next, until);
            true
        })
    }

    fn reset_password<'a>(
        &'a self,
        id: &'a str,
        epoch: i64,
        password: &'a str,
        until: i64,
    ) -> Step<'a, Option<Reset>> {
        self.step(move |d| {
            let a = d.accounts.get_mut(id).filter(|a| a.enabled && a.epoch == epoch)?;
            a.password = password.to_owned();
            a.epoch += 1;
            a.confirmed = true;
            let next = a.epoch;
            d.end(id, next, until);
            let before = d.keys.len();
            d.keys.retain(|k| k.user != id);
            let keys_ended = (before - d.keys.len()) as i64;
            let passkeys = d.passkeys.values().filter(|p| p.user == id).cloned().collect();
            Some(Reset { keys_ended, passkeys })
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

    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64, until: i64) -> Step<'a, bool> {
        self.step(move |d| {
            let Some(a) = d.accounts.get_mut(id).filter(|a| a.epoch == epoch) else {
                return false;
            };
            a.epoch += 1;
            let next = a.epoch;
            d.end(id, next, until);
            true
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

    fn enable<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool> {
        self.account_with(id, move |a| {
            let same = a.tenant == tenant;
            a.enabled |= same;
            same
        })
    }

    fn disable<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, Option<i64>> {
        Box::pin(async move {
            let next = self
                .step(move |d| {
                    let a = d.accounts.get_mut(id).filter(|a| a.tenant == tenant)?;
                    a.enabled = false;
                    a.epoch += 1;
                    let next = a.epoch;
                    d.end(id, next, until);
                    Some(next)
                })
                .await?;
            if let (Some(_), Some(members)) = (next, members) {
                members.forget(tenant, id, None).await?;
            }
            Ok(next)
        })
    }

    fn delete_account<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, bool> {
        let removed = self.step(move |d| {
            let found = d.accounts.get(id).is_some_and(|a| a.tenant == tenant);
            if found {
                d.accounts.remove(id);
                d.sessions.retain(|_, s| s.user != id);
                d.keys.retain(|k| k.user != id);
                d.totp.remove(id);
                d.recovery.retain(|(user, _)| user != id);
                d.passkeys.retain(|_, p| p.user != id);
                d.codes.retain(|_, c| c.user != id);
                d.end(id, i64::MAX, until);
            }
            found
        });
        Box::pin(async move {
            let found = removed.await?;
            if let (true, Some(members)) = (found, members) {
                members.forget(tenant, id, None).await?;
            }
            Ok(found)
        })
    }

    fn stop_two_step<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<Stopped>> {
        self.step(move |d| {
            let a = d.accounts.get_mut(id).filter(|a| a.tenant == tenant)?;
            a.epoch += 1;
            let epoch = a.epoch;
            d.end(id, epoch, until);
            d.recovery.retain(|(user, _)| user != id);
            let was_on = d.totp.remove(id).is_some_and(|row| row.enabled);
            Some(Stopped { epoch, was_on })
        })
    }

    fn remove_passkeys<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<Cleared>> {
        self.step(move |d| {
            let a = d.accounts.get_mut(id).filter(|a| a.tenant == tenant)?;
            a.epoch += 1;
            let epoch = a.epoch;
            d.end(id, epoch, until);
            let before = d.passkeys.len();
            d.passkeys.retain(|_, passkey| passkey.user != id);
            Some(Cleared { epoch, passkeys: (before - d.passkeys.len()) as i64 })
        })
    }

    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()> {
        self.step(move |d| {
            d.sessions.insert(session.id.clone(), session.clone());
        })
    }

    fn session_digest<'a>(&'a self, id: &'a str) -> Step<'a, Option<String>> {
        self.step(move |d| d.sessions.get(id).map(|session| session.digest.clone()))
    }

    fn rotate_session<'a>(
        &'a self,
        id: &'a str,
        old: &'a str,
        new: &'a str,
        now: i64,
        idle: i64,
    ) -> Step<'a, Option<Rotated>> {
        self.step(move |d| {
            let session = d.sessions.get_mut(id).filter(|s| s.digest == old && s.expires > now && s.ends > now)?;
            session.digest = new.to_owned();
            session.expires = idle;
            Some(Rotated { user: session.user.clone(), epoch: session.epoch, ends: session.ends, authenticated: session.authenticated })
        })
    }

    fn end_session<'a>(&'a self, id: &'a str, sid: &'a str, until: i64) -> Step<'a, bool> {
        self.step(move |d| {
            let found = d.sessions.remove(id).is_some();
            if found {
                d.ended_sessions.insert(sid.to_owned(), EndedSession { sid: sid.to_owned(), until });
            }
            found
        })
    }

    fn note_ended<'a>(&'a self, sid: &'a str, until: i64) -> Step<'a, ()> {
        self.step(move |d| {
            d.ended_sessions.insert(sid.to_owned(), EndedSession { sid: sid.to_owned(), until });
        })
    }

    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()> {
        self.step(move |d| d.sessions.retain(|_, s| s.user != user || s.expires > now))
    }

    fn ended_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<Ended>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            broken(self)?;
            let data = self.data();
            let mut found: Vec<Ended> =
                data.ended.values().filter(|e| e.user.as_str() > after && e.until > now).cloned().collect();
            found.sort_by(|a, b| a.user.cmp(&b.user));
            found.truncate(most as usize);
            Ok(found)
        })
    }

    fn ended_sessions_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<EndedSession>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            broken(self)?;
            let data = self.data();
            let mut found: Vec<EndedSession> =
                data.ended_sessions.values().filter(|e| e.sid.as_str() > after && e.until > now).cloned().collect();
            found.sort_by(|a, b| a.sid.cmp(&b.sid));
            found.truncate(most as usize);
            Ok(found)
        })
    }
}
