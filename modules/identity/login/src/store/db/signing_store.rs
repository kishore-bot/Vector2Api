//! The changes of the signing key in the database.

use v2_db_use::{Arg, Fun, Function, add, find, remove};

use super::tables::*;
use super::DbStore;
use crate::store::{SigningKey, SigningStore, Step, StoreError};

const ADD_SIGNING: Fun = Fun("add_signing_key");
const SIGNING: Fun = Fun("signing_keys");
const DROP_SIGNING: Fun = Fun("remove_signing_key");

const WHICH: Arg = Arg::text("id");
const SEAL: Arg = Arg::text("sealed");
const FROM: Arg = Arg::int("starts");
const ONLY: Arg = Arg::bool("alone");

/// Old changes are removed at the next one, so this many are never there.
const MOST: i64 = 500;

pub(super) fn functions() -> Vec<Function> {
    vec![
        Function::new(ADD_SIGNING, &[WHICH, SEAL, FROM, ONLY])
            .then(add(SIGNING_KEYS).set(ID.set(WHICH)).set(SEALED.set(SEAL)).set(STARTS.set(FROM)).set(ALONE.set(ONLY))),
        Function::new(SIGNING, &[])
            .then(find(SIGNING_KEYS).by(ID.asc()).limit(MOST))
            .gives(&[ID, SEALED, STARTS, ALONE]),
        Function::new(DROP_SIGNING, &[WHICH]).then(remove(SIGNING_KEYS).when(ID.eq(WHICH))).gives_count(),
    ]
}

impl SigningStore for DbStore {
    fn signing_keys(&self) -> Step<'_, Vec<SigningKey>> {
        Box::pin(async move {
            let rows = self.call(SIGNING, &[]).await?.rows()?;
            if rows.len() as i64 >= MOST {
                return Err(StoreError::Broken("v2_signing_keys has too many rows".into()));
            }
            rows.iter()
                .map(|row| {
                    let id: String = row.get(ID)?;
                    let generation = id.parse().map_err(|_| StoreError::Broken("a signing key has a bad id".into()))?;
                    Ok(SigningKey { generation, sealed: row.get(SEALED)?, starts: row.get(STARTS)?, alone: row.get(ALONE)? })
                })
                .collect()
        })
    }

    fn add_signing_key<'a>(&'a self, key: &'a SigningKey) -> Step<'a, bool> {
        Box::pin(async move {
            let args = [
                key.generation.to_string().as_str().into(),
                key.sealed.as_str().into(),
                key.starts.into(),
                key.alone.into(),
            ];
            self.fits(ADD_SIGNING, &args).await
        })
    }

    fn remove_signing_key(&self, generation: i64) -> Step<'_, ()> {
        Box::pin(async move { self.count(DROP_SIGNING, &[generation.to_string().as_str().into()]).await.map(drop) })
    }
}
