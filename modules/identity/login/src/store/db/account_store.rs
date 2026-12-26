//! Accounts and sessions on the database.

use v2_db_use::{Param, Reason, reason};

use super::database::DbStore;
use super::factors as f;
use super::rows;
use super::sessions as s;
use super::tables::*;
use super::users as u;
use crate::store::{Account, AccountStore, Ended, Reset, Session, Step};

fn joined(words: &[String]) -> Param {
    words.join(" ").into()
}

impl AccountStore for DbStore {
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

    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str, until: i64) -> Step<'a, bool> {
        Box::pin(async move {
            self.fits(u::SET_PASSWORD, &[id.into(), epoch.into(), password.into(), until.into()]).await
        })
    }

    fn reset_password<'a>(
        &'a self,
        id: &'a str,
        epoch: i64,
        password: &'a str,
        until: i64,
    ) -> Step<'a, Option<Reset>> {
        Box::pin(async move {
            // One transaction: the list of passkeys is the one at the reset.
            let done = self.database.transaction(async |transaction| {
                let args = [id.into(), epoch.into(), password.into(), until.into()];
                let keys_ended = transaction.run(u::RESET_PASSWORD, None, &args).await?.count()?;
                let passkeys = transaction.run(f::PASSKEYS_OF, None, &[id.into()]).await?;
                Ok((keys_ended, passkeys))
            });
            match done.await {
                Ok((keys_ended, found)) => {
                    Ok(Some(Reset { keys_ended, passkeys: rows::passkeys(found)? }))
                }
                Err(error) if reason(&error) == Reason::Conflict => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn rehash<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::REHASH, &[id.into(), old.into(), new.into()]).await })
    }

    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64, until: i64) -> Step<'a, bool> {
        Box::pin(async move { self.fits(u::BUMP_EPOCH, &[id.into(), epoch.into(), until.into()]).await })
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

    fn enable<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(u::ENABLE, &[id.into(), tenant.into()]).await })
    }

    fn disable<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<i64>> {
        Box::pin(async move {
            match self.call(u::DISABLE, &[id.into(), tenant.into(), until.into()]).await {
                Ok(answer) => Ok(Some(answer.value()?)),
                Err(error) if reason(&error) == Reason::Conflict => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn delete_account<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, bool> {
        Box::pin(async move { self.fits(u::DELETE_USER, &[id.into(), tenant.into(), until.into()]).await })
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
            self.call(s::ADD_SESSION, &args).await?;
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
            let found = self.call(s::ROTATE, &args).await?.rows()?;
            match found.first() {
                Some(row) => Ok(Some((row.get(USER_ID)?, row.get(EPOCH)?))),
                None => Ok(None),
            }
        })
    }

    fn end_session<'a>(&'a self, id: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(s::END_SESSION, &[id.into()]).await.map(drop) })
    }

    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()> {
        Box::pin(async move { self.count(s::PRUNE_SESSIONS, &[user.into(), now.into()]).await.map(drop) })
    }

    fn ended_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<Ended>> {
        Box::pin(async move {
            rows::ended(self.call(s::ENDED_AFTER, &[after.into(), now.into(), most.into()]).await?)
        })
    }
}
