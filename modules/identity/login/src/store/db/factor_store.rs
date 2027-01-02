//! Two-step login, codes and passkeys on the database.

use v2_db_use::{Reason, reason};

use super::codes as c;
use super::database::DbStore;
use super::factors as f;
use super::key_store::guarded_error;
use super::rows;
use super::tables::*;
use crate::crypto;
use crate::store::{Added, FactorStore, Once, Passkey, Purpose, Step, Totp};

impl FactorStore for DbStore {
    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>> {
        Box::pin(async move {
            let found = self.call(f::TOTP_OF, &[user.into()]).await?.rows()?;
            match found.first() {
                Some(row) => Ok(Some(Totp {
                    sealed: row.get(SEALED)?,
                    enabled: row.get(ENABLED)?,
                    last_step: row.get(LAST_STEP)?,
                    epoch: row.get(EPOCH)?,
                })),
                None => Ok(None),
            }
        })
    }

    fn start_totp<'a>(&'a self, user: &'a str, epoch: i64, sealed: &'a str) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [user.into(), sealed.into(), epoch.into()];
            let answer = self.call(f::START_TOTP, &args).await.map_err(guarded_error)?;
            Ok(answer.count()? > 0)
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
        Box::pin(async move {
            // Never on without its recovery codes: one transaction.
            let on = self.database.transaction(async |transaction| {
                let args = [user.into(), sealed.into(), step.into(), epoch.into()];
                if transaction.run(f::ENABLE_TOTP, None, &args).await?.count()? == 0 {
                    return Ok(false);
                }
                transaction.run(f::DROP_RECOVERY, None, &[user.into()]).await?;
                for id in recovery {
                    transaction.run(f::ADD_RECOVERY, None, &[id.as_str().into(), user.into()]).await?;
                }
                Ok(true)
            });
            on.await.map_err(guarded_error)
        })
    }

    fn use_totp_step<'a>(&'a self, user: &'a str, step: i64) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::USE_STEP, &[user.into(), step.into()]).await })
    }

    fn reseal_totp<'a>(&'a self, user: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::RESEAL_TOTP, &[user.into(), old.into(), new.into()]).await })
    }

    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::USE_RECOVERY, &[user.into(), id.into()]).await })
    }

    fn remove_totp<'a>(&'a self, user: &'a str, epoch: i64) -> Step<'a, bool> {
        Box::pin(async move {
            let answer = self.call(f::REMOVE_TOTP, &[user.into(), epoch.into()]).await.map_err(guarded_error)?;
            Ok(answer.count()? > 0)
        })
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
            self.fits(c::ADD_CODE, &args).await
        })
    }

    fn add_login_code<'a>(&'a self, code: &'a Once, most: i64, each: usize, now: i64) -> Step<'a, bool> {
        Box::pin(async move {
            let added = self.database.transaction(async |transaction| {
                // Without an address there is nothing to count by: one shared
                // count would let one client push out everybody.
                if !code.address.is_empty() {
                    let hold = crypto::digest_hex(&format!("passkey challenges\n{}", code.address));
                    transaction.run(c::HOLD_ADDRESS, None, &[hold.as_str().into(), now.into()]).await?;
                    let asked = [code.address.as_str().into(), now.into()];
                    let live = transaction.run(c::LOGIN_CODES_OF, None, &asked).await?.rows()?;
                    let over = (live.len() + 1).saturating_sub(each);
                    if over > 0 {
                        let oldest = live.iter().take(over).map(|row| row.get::<String>(ID));
                        let oldest = oldest.collect::<Result<Vec<_>, _>>()?;
                        transaction.run(c::DROP_CODES, None, &[oldest.into()]).await?;
                    }
                }
                let args = [
                    code.id.as_str().into(),
                    code.user.as_str().into(),
                    code.purpose.word().into(),
                    code.epoch.into(),
                    code.expires.into(),
                    code.address.as_str().into(),
                    most.into(),
                    now.into(),
                ];
                transaction.run(c::ADD_LOGIN_CODE, None, &args).await?;
                Ok(())
            });
            match added.await {
                Ok(()) => Ok(true),
                Err(error) if reason(&error) == Reason::Conflict => Ok(false),
                Err(error) => Err(error.into()),
            }
        })
    }

    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>> {
        Box::pin(async move {
            let found = self.call(c::TAKE_CODE, &[id.into(), now.into()]).await?.rows()?;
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
                address: String::new(),
            }))
        })
    }

    fn give_back_code<'a>(&'a self, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { Ok(self.count(c::GIVE_BACK_CODE, &[id.into()]).await? == 1) })
    }

    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, epoch: i64, most: i64) -> Step<'a, Added> {
        Box::pin(async move {
            let args = [
                passkey.id.as_str().into(),
                passkey.user.as_str().into(),
                passkey.name.as_str().into(),
                passkey.algorithm.into(),
                passkey.public_key.as_str().into(),
                passkey.counter.into(),
                most.into(),
                epoch.into(),
                passkey.added.into(),
            ];
            match self.call(f::ADD_PASSKEY, &args).await {
                Ok(_) => Ok(Added::Yes),
                Err(error) if error.code() == "E_LIMIT" => Ok(Added::Full),
                Err(error) if reason(&error) == Reason::Conflict => Ok(Added::Taken),
                Err(error) => Err(guarded_error(error)),
            }
        })
    }

    fn passkey<'a>(&'a self, id: &'a str) -> Step<'a, Option<Passkey>> {
        Box::pin(async move { Ok(rows::passkeys(self.call(f::PASSKEY, &[id.into()]).await?)?.pop()) })
    }

    fn passkeys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<Passkey>> {
        Box::pin(async move { rows::passkeys(self.call(f::PASSKEYS_OF, &[user.into()]).await?) })
    }

    fn use_passkey<'a>(&'a self, id: &'a str, old: i64, new: i64, now: i64) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::USE_PASSKEY, &[id.into(), old.into(), new.into(), now.into()]).await })
    }

    fn remove_passkey<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(f::REMOVE_PASSKEY, &[user.into(), id.into()]).await })
    }
}
