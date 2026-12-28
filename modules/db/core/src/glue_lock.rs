//! The services of `lock=`: `db.begin_locked/1` for a command that Python runs and
//! `db.run_locked/1` for one that the engine answers alone. Only the modules whose
//! database has such a lock name them in their `module.toml`.

use std::sync::Arc;

use v2_sdk::{Error, Reply, Val};

use crate::backend::Backend;
use crate::datum::Datum;
use crate::cells::{int, option, parts, text};
use crate::glue::Glue;
use crate::lock::lock_key;

const AT: &str = "a command with lock=";

/// The number of the lock of this name for this tenant.
pub(crate) fn key_of(name: &str, tenant: &Datum) -> i64 {
    match tenant {
        Datum::Null => lock_key(name, None),
        Datum::Text(tenant) => lock_key(name, Some(tenant)),
        Datum::Int(tenant) => lock_key(name, Some(&tenant.to_string())),
        other => lock_key(name, Some(&format!("{other:?}"))),
    }
}

impl<B: Backend> Glue<B> {
    /// `[entry, transaction of the caller or NULL, lock name, tenant or NULL]`.
    /// Answers the transaction number, or NULL as `db.begin/1` does.
    pub async fn begin_locked(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 4, AT)?;
        let tenant = option(&f[3]).map(|value| text(value, AT)).transpose()?;
        let key = lock_key(text(&f[2], AT)?, tenant);
        let parent = match option(&f[1]) {
            Some(value) => Some(u64::try_from(int(value, AT)?).map_err(|_| Error::failed("E_INTERNAL", "a wrong transaction"))?),
            None => None,
        };
        self.begin_as(text(&f[0], AT)?, true, parent, Some(key)).await
    }

    /// Begins a transaction of the entry and answers its number, or NULL as `db.begin/1` does.
    pub(crate) async fn begin_as(&self, name: &str, writes: bool, parent: Option<u64>, lock: Option<i64>) -> Result<Reply, Error> {
        let number = self.open_tx(name, writes, parent, lock, None).await?;
        Ok(Reply::Value(number.map_or(Val::Null, |id| Val::Int(i64::try_from(id).unwrap_or(i64::MAX)))))
    }

    /// Begins a transaction, under the number `chosen` or the next of the module.
    /// None: the database has one writer and the transaction `parent` holds it.
    pub(crate) async fn open_tx(
        &self,
        name: &str,
        writes: bool,
        parent: Option<u64>,
        lock: Option<i64>,
        chosen: Option<u64>,
    ) -> Result<Option<u64>, Error> {
        self.ensure_sweeper();
        let (index, db) = {
            let state = self.lock();
            let index = state
                .loads
                .iter()
                .position(|load| load.entry == name)
                .ok_or_else(|| Error::failed("E_INTERNAL", format!("the entry {name:?} is not loaded")))?;
            (index, Arc::clone(&state.loads[index].db))
        };
        db.sweep().await;
        // A second writer would wait for its own caller, which waits for it.
        if writes && parent.is_some_and(|parent| self.holds_the_writer(parent, &db)) {
            return Ok(None);
        }
        let local = match lock {
            Some(key) => db.begin_locked(key).await?,
            None => db.begin(writes).await?,
        };
        let mut state = self.lock();
        let id = chosen.unwrap_or_else(|| {
            state.next_tx += 1;
            state.next_tx
        });
        state.txs.insert(id, (index, local));
        Ok(Some(id))
    }
}
