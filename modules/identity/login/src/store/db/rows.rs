//! Rows of the database as records.

use v2_db_use::{Answer, Row};
use v2_sdk::Error;

use super::tables::*;
use crate::store::{Account, ApiKey, Passkey, StoreError};

pub(super) fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn account(row: &Row) -> Result<Account, Error> {
    Ok(Account {
        id: row.get(ID)?,
        tenant: row.get(TENANT)?,
        username: row.get(USERNAME)?,
        password: row.get(PASSWORD)?,
        epoch: row.get(EPOCH)?,
        permissions: words(&row.get::<String>(PERMISSIONS)?),
        enabled: row.get(ENABLED)?,
        confirmed: row.get(CONFIRMED)?,
        known: words(&row.get::<String>(KNOWN)?),
    })
}

fn key(row: &Row) -> Result<ApiKey, Error> {
    Ok(ApiKey {
        id: row.get(ID)?,
        user: row.get(USER_ID)?,
        digest: row.get(DIGEST)?,
        tenant: row.get(TENANT)?,
        name: row.get(NAME)?,
        cap: words(&row.get::<String>(CAP)?),
        expires: row.get(EXPIRES)?,
    })
}

fn passkey(row: &Row) -> Result<Passkey, Error> {
    Ok(Passkey {
        id: row.get(ID)?,
        user: row.get(USER_ID)?,
        name: row.get(NAME)?,
        algorithm: row.get(ALGORITHM)?,
        public_key: row.get(PUBLIC_KEY)?,
        counter: row.get(COUNTER)?,
    })
}

fn each<T>(answer: Answer, read: fn(&Row) -> Result<T, Error>) -> Result<Vec<T>, StoreError> {
    Ok(answer.rows()?.iter().map(read).collect::<Result<_, _>>()?)
}

pub(super) fn accounts(answer: Answer) -> Result<Vec<Account>, StoreError> {
    each(answer, account)
}

pub(super) fn keys(answer: Answer) -> Result<Vec<ApiKey>, StoreError> {
    each(answer, key)
}

pub(super) fn passkeys(answer: Answer) -> Result<Vec<Passkey>, StoreError> {
    each(answer, passkey)
}
