//! The store on the database of the app, through `v2-db-use`. Each file of
//! functions has its operations in the `*_store.rs` file beside it.

mod account_store;
mod clean;
mod codes;
mod database;
mod factor_store;
mod factors;
mod guard;
mod key_store;
mod keys;
pub(crate) mod person;
mod rows;
mod sessions;
mod signing_store;
mod tables;
mod users;

use v2_db_use::Function;

use super::{Step, Store};
use crate::rules::lockout;

pub(crate) use self::database::DbStore;

/// The owner of the tables.
pub(crate) const OWNER: &str = "login";

pub(crate) fn tables_of_module() -> [v2_db_use::Table; 11] {
    tables::tables()
}

pub(crate) fn functions_of_module() -> Vec<Function> {
    let mut all = users::functions();
    all.extend(sessions::functions());
    all.extend(keys::functions());
    all.extend(factors::functions());
    all.extend(codes::functions());
    all.extend(clean::functions());
    all.extend(person::functions());
    all.extend(signing_store::functions());
    all
}

impl Store for DbStore {
    fn database(&self) -> Option<&v2_db_use::Store> {
        Some(&self.database)
    }

    fn load(&self) -> Step<'_, ()> {
        Box::pin(async { Ok(self.database.load().await?) })
    }

    fn clean(&self, now: i64) -> Step<'_, ()> {
        Box::pin(self.clean_block(now))
    }

    fn clean_attempts(&self, now: i64) -> Step<'_, ()> {
        Box::pin(async move {
            self.count(keys::CLEAN_ATTEMPTS, &[(now - lockout::FORGET).into()]).await.map(drop)
        })
    }
}
