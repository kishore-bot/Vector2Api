//! The store on the database of the app, through `v2-db-use`.

mod database;
mod factors;
mod rows;
mod tables;
mod users;

use v2_db_use::{Function, Param, Reason, reason};

use self::factors as f;
use self::tables::*;
use self::users as u;
use super::{Account, Added, ApiKey, Once, Passkey, Purpose, Session, Step, Store, Totp};
use crate::rules::lockout::{self, Policy};

pub(crate) use self::database::DbStore;

/// The owner of the tables.
pub(crate) const OWNER: &str = "login";

pub(crate) fn tables_of_module() -> [v2_db_use::Table; 8] {
    tables::tables()
}

pub(crate) fn functions_of_module() -> Vec<Function> {
    let mut all = u::functions();
    all.extend(f::functions());
    all
}

fn joined(words: &[String]) -> Param {
    words.join(" ").into()
}

impl Store for DbStore {
    fn load(&self) -> Step<'_, ()> {
        Box::pin(async { Ok(self.database.load().await?) })
    }

    fn add_account<'a>(&'a self, account: &'a Account) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [
                account.id.as_str().into(),
                account.tenant.as_str().into(),
                account.username.as_str().into(),
                account.password.as_str().into(),
                joined(&account.permissions),
                account.confirmed.into(),
            ];
            self.fits(u::ADD_USER, &args).await
        })
    }

    fn account_by_name<'a>(&'a self, name: &'a str) -> Step<'a, Option<Account>> {
        Box::pin(async move {
            let answer = self.call(u::USER_BY_NAME, &[name.into()]).await?;
            Ok(rows::accounts(answer)?.pop())
        })
    }

    fn account<'a>(&'a self, id: &'a str) -> Step<'a, Option<Account>> {
        Box::pin(async move {
            let answer = self.call(u::USER_BY_ID, &[id.into()]).await?;
            Ok(rows::accounts(answer)?.pop())
        })
    }

    fn accounts<'a>(&'a self, ids: &'a [String]) -> Step<'a, Vec<Account>> {
        Box::pin(async move { rows::accounts(self.call(u::USERS_BY_ID, &[ids.to_vec().into()]).await?) })
    }

    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::SET_PASSWORD, &[id.into(), epoch.into(), password.into()]).await })
    }

    fn rehash<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::REHASH, &[id.into(), old.into(), new.into()]).await })
    }

    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::BUMP_EPOCH, &[id.into(), epoch.into()]).await })
    }

    fn set_known<'a>(&'a self, id: &'a str, old: &'a [String], new: &'a [String]) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::SET_KNOWN, &[id.into(), joined(old), joined(new)]).await })
    }

    fn set_confirmed<'a>(&'a self, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::SET_CONFIRMED, &[id.into()]).await })
    }

    fn set_permissions<'a>(&'a self, tenant: &'a str, id: &'a str, permissions: &'a [String]) -> Step<'a, bool> {
        Box::pin(async move {
            self.done(u::SET_PERMISSIONS, &[id.into(), tenant.into(), joined(permissions)]).await
        })
    }

    fn set_enabled<'a>(&'a self, tenant: &'a str, id: &'a str, enabled: bool) -> Step<'a, bool> {
        Box::pin(async move {
            if enabled {
                self.done(u::ENABLE, &[id.into(), tenant.into(), true.into()]).await
            } else {
                self.done(u::DISABLE, &[id.into(), tenant.into()]).await
            }
        })
    }

    fn delete_account<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move {
            let gone = self.done(u::DELETE_USER, &[id.into(), tenant.into()]).await?;
            if gone {
                self.count(u::DELETE_CODES, &[id.into()]).await?;
            }
            Ok(gone)
        })
    }

    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()> {
        Box::pin(async move {
            let args = [
                session.id.as_str().into(),
                session.user.as_str().into(),
                session.digest.as_str().into(),
                session.epoch.into(),
                session.expires.into(),
            ];
            self.call(u::ADD_SESSION, &args).await?;
            Ok(())
        })
    }

    fn rotate_session<'a>(
        &'a self,
        id: &'a str,
        old: &'a str,
        new: &'a str,
        now: i64,
    ) -> Step<'a, Option<(String, i64)>> {
        Box::pin(async move {
            let args = [id.into(), old.into(), new.into(), now.into()];
            let found = self.call(u::ROTATE, &args).await?.rows()?;
            match found.first() {
                Some(row) => Ok(Some((row.get(USER_ID)?, row.get(EPOCH)?))),
                None => Ok(None),
            }
        })
    }

    fn end_session<'a>(&'a self, id: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(u::END_SESSION, &[id.into()]).await.map(drop) })
    }

    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()> {
        Box::pin(async move { self.count(u::PRUNE_SESSIONS, &[user.into(), now.into()]).await.map(drop) })
    }

    fn attempt<'a>(&'a self, key: &'a str, policy: Policy, now: i64) -> Step<'a, bool> {
        Box::pin(async move { Ok(self.counting(key, policy, now).await?) })
    }

    fn refund<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(f::REFUND, &[key.into()]).await.map(drop) })
    }

    fn forget<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(f::FORGET, &[key.into()]).await.map(drop) })
    }

    fn add_key<'a>(&'a self, key: &'a ApiKey, most: i64) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [
                key.id.as_str().into(),
                key.user.as_str().into(),
                key.digest.as_str().into(),
                key.tenant.as_str().into(),
                key.name.as_str().into(),
                joined(&key.cap),
                key.expires.into(),
                most.into(),
            ];
            self.fits(f::ADD_KEY, &args).await
        })
    }

    fn keys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<ApiKey>> {
        Box::pin(async move { rows::keys(self.call(f::KEYS_OF, &[user.into()]).await?) })
    }

    fn remove_key<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::REMOVE_KEY, &[user.into(), id.into()]).await })
    }

    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>> {
        Box::pin(async move { rows::keys(self.call(f::KEYS_AFTER, &[after.into(), most.into()]).await?) })
    }

    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>> {
        Box::pin(async move {
            let found = self.call(f::TOTP_OF, &[user.into()]).await?.rows()?;
            match found.first() {
                Some(row) => Ok(Some(Totp {
                    sealed: row.get(SEALED)?,
                    enabled: row.get(ENABLED)?,
                    last_step: row.get(LAST_STEP)?,
                })),
                None => Ok(None),
            }
        })
    }

    fn start_totp<'a>(&'a self, user: &'a str, sealed: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::START_TOTP, &[user.into(), sealed.into()]).await })
    }

    fn enable_totp<'a>(
        &'a self,
        user: &'a str,
        sealed: &'a str,
        step: i64,
        recovery: &'a [String],
    ) -> Step<'a, bool> {
        Box::pin(async move {
            // Never on without its recovery codes: one transaction.
            let on = self.database.transaction(async |transaction| {
                let args = [user.into(), sealed.into(), step.into()];
                if transaction.run(f::ENABLE_TOTP, None, &args).await?.count()? == 0 {
                    return Ok(false);
                }
                transaction.run(f::DROP_RECOVERY, None, &[user.into()]).await?;
                for id in recovery {
                    transaction.run(f::ADD_RECOVERY, None, &[id.as_str().into(), user.into()]).await?;
                }
                Ok(true)
            });
            Ok(on.await?)
        })
    }

    fn use_totp_step<'a>(&'a self, user: &'a str, step: i64) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::USE_STEP, &[user.into(), step.into()]).await })
    }

    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::USE_RECOVERY, &[user.into(), id.into()]).await })
    }

    fn remove_totp<'a>(&'a self, user: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(f::REMOVE_TOTP, &[user.into()]).await.map(drop) })
    }

    fn add_code<'a>(&'a self, code: &'a Once, most: i64, now: i64) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [
                code.id.as_str().into(),
                code.user.as_str().into(),
                code.purpose.word().into(),
                code.epoch.into(),
                code.expires.into(),
                most.into(),
                now.into(),
            ];
            let fun = if code.purpose == Purpose::Login { f::ADD_LOGIN_CODE } else { f::ADD_CODE };
            self.fits(fun, &args).await
        })
    }

    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>> {
        Box::pin(async move {
            let found = self.call(f::TAKE_CODE, &[id.into(), now.into()]).await?.rows()?;
            let Some(row) = found.first() else {
                return Ok(None);
            };
            let Some(purpose) = Purpose::of(&row.get::<String>(PURPOSE)?) else {
                return Ok(None);
            };
            Ok(Some(Once {
                id: id.to_owned(),
                user: row.get(USER_ID)?,
                purpose,
                epoch: row.get(EPOCH)?,
                expires: row.get(EXPIRES)?,
            }))
        })
    }

    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, most: i64) -> Step<'a, Added> {
        Box::pin(async move {
            let args = [
                passkey.id.as_str().into(),
                passkey.user.as_str().into(),
                passkey.name.as_str().into(),
                passkey.algorithm.into(),
                passkey.public_key.as_str().into(),
                passkey.counter.into(),
                most.into(),
            ];
            match self.call(f::ADD_PASSKEY, &args).await {
                Ok(_) => Ok(Added::Yes),
                Err(error) if error.code() == "E_LIMIT" => Ok(Added::Full),
                Err(error) if reason(&error) == Reason::Conflict => Ok(Added::Taken),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn passkey<'a>(&'a self, id: &'a str) -> Step<'a, Option<Passkey>> {
        Box::pin(async move { Ok(rows::passkeys(self.call(f::PASSKEY, &[id.into()]).await?)?.pop()) })
    }

    fn passkeys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<Passkey>> {
        Box::pin(async move { rows::passkeys(self.call(f::PASSKEYS_OF, &[user.into()]).await?) })
    }

    fn raise_counter<'a>(&'a self, id: &'a str, old: i64, new: i64) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::RAISE_COUNTER, &[id.into(), old.into(), new.into()]).await })
    }

    fn remove_passkey<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::REMOVE_PASSKEY, &[user.into(), id.into()]).await })
    }

    fn clean(&self, now: i64) -> Step<'_, ()> {
        Box::pin(async move {
            self.count(f::CLEAN_ATTEMPTS, &[(now - lockout::FORGET).into()]).await.map(drop)
        })
    }
}
