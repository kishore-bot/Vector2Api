//! Flag overrides and the audit record share one transaction.

use std::fmt::Write;

use aws_lc_rs::digest::{Context, SHA256};
use v2_db_use::{Param, Store, Transaction};
use v2_sdk::{Error, Host};

use crate::{invalid, unavailable};

pub(crate) use crate::tables::*;

const MAX_OVERRIDES: usize = 16_384;

pub(crate) struct DbStore {
    pub inner: Store,
    pub namespace: String,
}

pub(crate) struct StoredOverride {
    pub tenant: String,
    pub user: String,
    pub name: String,
    pub value: u8,
}

pub(crate) struct Change<'a> {
    pub tenant: &'a str,
    pub actor: &'a str,
    pub user: &'a str,
    pub name: &'a str,
    pub value: Option<u8>,
}

fn id(parts: &[&str]) -> String {
    let mut hash = Context::new(&SHA256);
    for part in parts {
        hash.update(part.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(part.as_bytes());
    }
    let mut key = String::with_capacity(64);
    for byte in hash.finish().as_ref() {
        let _ = write!(key, "{byte:02x}");
    }
    key
}

impl DbStore {
    pub fn open(host: &Host, database: &str, namespace: String) -> Result<Self, Error> {
        let inner = Store::open(host.uses(), 0, database, "flags", &tables(), &functions())?;
        Ok(Self { inner, namespace })
    }

    pub async fn initialize(&self) -> Result<(), Error> {
        self.inner.run(INIT, None, None, &[self.namespace.as_str().into()]).await?;
        Ok(())
    }

    pub async fn version(&self) -> Result<i64, Error> {
        self.inner.run(VERSION, None, None, &[self.namespace.as_str().into()]).await?.row()?.get(NUMBER)
    }

    pub async fn snapshot(&self) -> Result<(i64, Vec<StoredOverride>), Error> {
        for _ in 0..3 {
            let before = self.version().await?;
            let mut found = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let args = [self.namespace.as_str().into(), cursor.into()];
                let (rows, next) = self.inner.run(OVERRIDES, None, None, &args).await?.page()?;
                for row in rows {
                    if found.len() == MAX_OVERRIDES {
                        return Err(invalid("the namespace has too many flag overrides"));
                    }
                    let value = row.get::<i64>(VALUE)?;
                    if !(0..=100).contains(&value) {
                        return Err(unavailable());
                    }
                    found.push(StoredOverride {
                        tenant: row.get(TENANT)?,
                        user: row.get(USER)?,
                        name: row.get(NAME)?,
                        value: value as u8,
                    });
                }
                match next {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            if before == self.version().await? {
                return Ok((before, found));
            }
        }
        Err(unavailable())
    }

    /// The first statement serializes writers for the namespace.
    pub async fn begin_change(&self) -> Result<Transaction<'_>, Error> {
        let tx = self.inner.begin().await?;
        let n = tx.run(BUMP, None, &[self.namespace.as_str().into()]).await?.count()?;
        if n != 1 {
            return Err(unavailable());
        }
        Ok(tx)
    }

    pub async fn change(&self, change: Change<'_>) -> Result<(), Error> {
        let tx = self.begin_change().await?;
        let ns = self.namespace.as_str();
        let key = id(&[ns, change.tenant, change.user, change.name]);
        if let Some(value) = change.value {
            let exists = tx.run(EXISTS, None, &[key.as_str().into()]).await?.count()? > 0;
            let total = tx.run(TOTAL, None, &[ns.into()]).await?.count()?;
            let own = tx.run(HELD, None, &[ns.into(), change.tenant.into()]).await?.count()?;
            if !exists && !room(total, own) {
                return Err(invalid("there are too many flag overrides. Clear one first"));
            }
            tx.run(SET, None, &[
                key.into(), ns.into(), change.tenant.into(), change.user.into(), change.name.into(),
                i64::from(value).into(),
            ]).await?;
        } else {
            tx.run(CLEAR, None, &[key.into()]).await?;
        }
        let version: i64 = tx.run(VERSION, None, &[ns.into()]).await?.row()?.get(NUMBER)?;
        let args: [Param; 7] = [
            format!("{ns}:{version}").into(), ns.into(), change.tenant.into(), change.user.into(),
            change.name.into(), change.actor.into(), change.value.map_or(-1, i64::from).into(),
        ];
        tx.run(AUDIT, None, &args).await?;
        tx.commit().await
    }
}

/// Whether a tenant that holds `own` of the `total` overrides may add one. It
/// may not hold more than what is still free, so no tenant takes over half and
/// the next one always finds places.
fn room(total: i64, own: i64) -> bool {
    own < MAX_OVERRIDES as i64 - total
}

#[cfg(test)]
mod tests {
    use super::{MAX_OVERRIDES, room};

    /// How many new overrides a tenant gets in when `total` are taken.
    fn filled(total: &mut i64) -> i64 {
        let mut own = 0;
        while room(*total, own) {
            *total += 1;
            own += 1;
        }
        own
    }

    #[test]
    fn one_tenant_cannot_take_the_places_of_the_others() {
        let mut total = 0;
        let first = filled(&mut total);
        assert_eq!(first, MAX_OVERRIDES as i64 / 2);
        let second = filled(&mut total);
        assert_eq!(second, MAX_OVERRIDES as i64 / 4);
        for _ in 0..30 {
            filled(&mut total);
        }
        assert!(total <= MAX_OVERRIDES as i64, "the total still holds");
    }
}
