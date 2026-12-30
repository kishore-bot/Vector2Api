//! Accounts and sessions on the database.

use v2_db_use::{Param, Reason, reason};
use v2_sdk::Error;

use crate::members::Memberships;

use super::database::DbStore;
use super::factors as f;
use super::rows;
use super::sessions as s;
use super::tables::*;
use super::users as u;
use crate::store::{Account, AccountStore, Ended, EndedSession, Reset, Rotated, Session, Step, Stopped};

fn joined(words: &[String]) -> Param {
    words.join(" ").into()
}

/// A conflict here is not "no such account": it keeps the words but not the code.
async fn leave_roles(
    members: Option<&dyn Memberships>,
    tenant: &str,
    user: &str,
    transaction: i64,
) -> Result<(), Error> {
    let Some(members) = members else {
        return Ok(());
    };
    members.forget(tenant, user, Some(transaction)).await.map_err(|error| match reason(&error) {
        Reason::Conflict => Error::failed("E_ROLES", "the stored roles of the account could not be removed"),
        _ => error,
    })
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

    fn disable<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, Option<i64>> {
        Box::pin(async move {
            let done = self.database.transaction(async |transaction| {
                let args = [id.into(), tenant.into(), until.into()];
                let epoch: i64 = transaction.run(u::DISABLE, None, &args).await?.value()?;
                leave_roles(members, tenant, id, transaction.id()).await?;
                Ok(epoch)
            });
            match done.await {
                Ok(epoch) => Ok(Some(epoch)),
                Err(error) if reason(&error) == Reason::Conflict => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn delete_account<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, bool> {
        Box::pin(async move {
            let done = self.database.transaction(async |transaction| {
                let args = [id.into(), tenant.into(), until.into()];
                transaction.run(u::DELETE_USER, None, &args).await?;
                leave_roles(members, tenant, id, transaction.id()).await
            });
            match done.await {
                Ok(()) => Ok(true),
                Err(error) if reason(&error) == Reason::Conflict => Ok(false),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn stop_two_step<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<Stopped>> {
        Box::pin(async move {
            let done = self.database.transaction(async |transaction| {
                let args = [id.into(), tenant.into(), until.into()];
                let on: i64 = transaction.run(u::STOP_TWO_STEP, None, &args).await?.value()?;
                // The row is locked by now: this is the epoch that was written.
                let account = transaction.run(u::USER_BY_ID, None, &[id.into()]).await?;
                Ok((on, account))
            });
            match done.await {
                Ok((on, account)) => {
                    let epoch = rows::accounts(account)?.pop().map(|account| account.epoch);
                    Ok(epoch.map(|epoch| Stopped { epoch, was_on: on > 0 }))
                }
                Err(error) if reason(&error) == Reason::Conflict => Ok(None),
                Err(error) => Err(error.into()),
            }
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
                session.ends.into(),
                session.authenticated.into(),
            ];
            self.call(s::ADD_SESSION, &args).await?;
            Ok(())
        })
    }

    fn session_digest<'a>(&'a self, id: &'a str) -> Step<'a, Option<String>> {
        Box::pin(async move {
            let found = self.call(s::SESSION_DIGEST, &[id.into()]).await?.rows()?;
            Ok(match found.first() {
                Some(row) => Some(row.get(DIGEST)?),
                None => None,
            })
        })
    }

    fn rotate_session<'a>(
        &'a self,
        id: &'a str,
        old: &'a str,
        new: &'a str,
        now: i64,
        idle: i64,
    ) -> Step<'a, Option<Rotated>> {
        Box::pin(async move {
            let args = [id.into(), old.into(), new.into(), now.into(), idle.into()];
            let found = self.call(s::ROTATE, &args).await?.rows()?;
            match found.first() {
                Some(row) => Ok(Some(Rotated { user: row.get(USER_ID)?, epoch: row.get(EPOCH)?, ends: row.get(ENDS_AT)?, authenticated: row.get(AUTH_AT)? })),
                None => Ok(None),
            }
        })
    }

    fn end_session<'a>(&'a self, id: &'a str, sid: &'a str, until: i64) -> Step<'a, bool> {
        Box::pin(async move { self.fits(s::END_SESSION, &[id.into(), sid.into(), until.into()]).await })
    }

    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()> {
        Box::pin(async move { self.count(s::PRUNE_SESSIONS, &[user.into(), now.into()]).await.map(drop) })
    }

    fn ended_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<Ended>> {
        Box::pin(async move {
            rows::ended(self.call(s::ENDED_AFTER, &[after.into(), now.into(), most.into()]).await?)
        })
    }

    fn ended_sessions_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<EndedSession>> {
        Box::pin(async move {
            let args = [after.into(), now.into(), most.into()];
            rows::ended_sessions(self.call(s::ENDED_SESSIONS_AFTER, &args).await?)
        })
    }
}
