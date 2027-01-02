//! Two-step login, codes and passkeys in memory.

use super::Memory;
use crate::store::{Added, FactorStore, Once, Passkey, Step, Totp};

impl FactorStore for Memory {
    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>> {
        self.step(move |d| d.totp.get(user).cloned())
    }

    fn start_totp<'a>(&'a self, user: &'a str, epoch: i64, sealed: &'a str) -> Step<'a, bool> {
        self.guarded(user, epoch, move |d| {
            if d.totp.get(user).is_some_and(|row| row.enabled) {
                return false;
            }
            let new = Totp { sealed: sealed.to_owned(), enabled: false, last_step: 0, epoch };
            d.totp.insert(user.to_owned(), new);
            true
        })
    }

    fn enable_totp<'a>(
        &'a self,
        user: &'a str,
        epoch: i64,
        sealed: &'a str,
        step: i64,
        recovery: &'a [String],
    ) -> Step<'a, bool> {
        self.guarded(user, epoch, move |d| {
            let row = d.totp.get_mut(user).filter(|r| !r.enabled && r.sealed == sealed && r.epoch == epoch);
            let Some(row) = row else {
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

    fn reseal_totp<'a>(&'a self, user: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool> {
        self.step(move |d| match d.totp.get_mut(user) {
            Some(row) if row.sealed == old => {
                row.sealed = new.to_owned();
                true
            }
            _ => false,
        })
    }

    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| d.recovery.remove(&(user.to_owned(), id.to_owned())))
    }

    fn remove_totp<'a>(&'a self, user: &'a str, epoch: i64) -> Step<'a, bool> {
        self.guarded(user, epoch, move |d| {
            d.recovery.retain(|(u, _)| u != user);
            d.totp.remove(user).is_some()
        })
    }

    fn add_code<'a>(&'a self, code: &'a Once, most: i64, now: i64) -> Step<'a, bool> {
        self.step(move |d| d.put_code(code, most, now))
    }

    fn add_login_code<'a>(&'a self, code: &'a Once, most: i64, each: usize, now: i64) -> Step<'a, bool> {
        self.step(move |d| {
            if !code.address.is_empty() {
                let mine = d.codes.values().filter(|c| c.address == code.address && c.expires > now);
                let mut mine: Vec<(i64, String)> = mine.map(|c| (c.expires, c.id.clone())).collect();
                mine.sort();
                for (_, id) in mine.iter().take((mine.len() + 1).saturating_sub(each)) {
                    d.codes.remove(id);
                }
            }
            d.put_code(code, most, now)
        })
    }

    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>> {
        self.step(move |d| {
            let code = d.codes.remove(id).filter(|c| c.expires > now)?;
            d.used_codes.insert(id.to_owned(), code.clone());
            Some(code)
        })
    }

    fn give_back_code<'a>(&'a self, id: &'a str) -> Step<'a, bool> {
        self.step(move |d| match d.used_codes.remove(id) {
            Some(code) => d.codes.insert(id.to_owned(), code).is_none(),
            None => false,
        })
    }

    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, epoch: i64, most: i64) -> Step<'a, Added> {
        self.guarded(&passkey.user, epoch, move |d| {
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

    fn use_passkey<'a>(&'a self, id: &'a str, old: i64, new: i64, now: i64) -> Step<'a, bool> {
        self.step(move |d| match d.passkeys.get_mut(id) {
            Some(passkey) if passkey.counter == old => {
                passkey.counter = new;
                passkey.last_used = now;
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
}
