//! The lock and the API keys on the database.

use v2_db_use::{Reason, reason};
use v2_sdk::Error;

use super::database::DbStore;
use super::keys as k;
use super::rows;
use crate::rules::lockout::Policy;
use crate::store::{ApiKey, KeyStore, Step, StoreError};

/// The error of a guarded function: a missing account changed too.
pub(super) fn guarded_error(error: Error) -> StoreError {
    match reason(&error) {
        Reason::NotFound => StoreError::Changed,
        _ => error.into(),
    }
}

impl KeyStore for DbStore {
    fn attempt<'a>(&'a self, key: &'a str, policy: Policy, now: i64) -> Step<'a, bool> {
        Box::pin(async move { Ok(self.counting(key, policy, now).await?) })
    }

    fn refund<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(k::REFUND, &[key.into()]).await.map(drop) })
    }

    fn forget<'a>(&'a self, key: &'a str) -> Step<'a, ()> {
        Box::pin(async move { self.count(k::FORGET, &[key.into()]).await.map(drop) })
    }

    fn add_key<'a>(&'a self, key: &'a ApiKey, epoch: i64, most: i64) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [
                key.id.as_str().into(),
                key.user.as_str().into(),
                key.digest.as_str().into(),
                key.tenant.as_str().into(),
                key.name.as_str().into(),
                key.cap.join(" ").into(),
                key.expires.into(),
                most.into(),
                epoch.into(),
            ];
            match self.call(k::ADD_KEY, &args).await {
                Ok(_) => Ok(true),
                Err(error) if error.code() == "E_LIMIT" => Ok(false),
                Err(error) => Err(guarded_error(error)),
            }
        })
    }

    fn keys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<ApiKey>> {
        Box::pin(async move { rows::keys(self.call(k::KEYS_OF, &[user.into()]).await?) })
    }

    fn remove_key<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool> {
        Box::pin(async move { self.done(k::REMOVE_KEY, &[user.into(), id.into()]).await })
    }

    fn remove_keys<'a>(&'a self, user: &'a str) -> Step<'a, i64> {
        Box::pin(async move { self.count(k::REMOVE_KEYS, &[user.into()]).await })
    }

    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>> {
        Box::pin(async move { rows::keys(self.call(k::KEYS_AFTER, &[after.into(), most.into()]).await?) })
    }
}
