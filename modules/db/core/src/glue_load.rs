//! `db.load/1`: the models and plans of one owner join an entry. The first owner
//! opens the driver; the others share it, its pool and its transactions.

use std::sync::{Arc, PoisonError};

use v2_sdk::{Error, Level, Reply, Val};

use crate::backend::Backend;
use crate::cells::{parts, text};
use crate::db::{Db, Limits};
use crate::decode;
use crate::fixed::DdlStep;
use crate::glue::{Glue, Load, TokioPause};
use crate::model::Catalog;
use crate::owners;
use crate::plan::Plan;
use crate::seal::Keys;

const AT: &str = "db.glue";

impl<B: Backend> Glue<B> {
    /// `db.load/1`: `[entry, catalog, plans, owner]`, with `""` as the owner for the
    /// app. Gives the plan numbers. It runs at startup only.
    ///
    /// # Errors
    /// The owner is loaded already, a table name is not allowed, or a plan is wrong.
    pub fn load(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 4, AT)?;
        let name = text(&f[0], AT)?;
        let owner = text(&f[3], AT)?;
        if !owner.is_empty() {
            decode::tenant_said(&f[1])?;
        }
        let (catalog, plans) = decode::load(&f[1], &f[2])?;
        let _one_at_a_time = self.inner.loading.lock().unwrap_or_else(PoisonError::into_inner);
        // What the entry holds already: one database to join, and the other tables.
        let shared = {
            let state = self.lock();
            let mut shared = None;
            for load in state.loads.iter().filter(|load| load.entry == name) {
                if load.owner == owner && !load.fixed {
                    return Err(Error::refused("E_CONFLICT", format!("the entry {name:?} is loaded already")));
                }
                owners::no_table_twice(&load.owner, load.db.catalog(), owner, &catalog)?;
                shared = Some(Arc::clone(&load.db));
            }
            shared
        };
        owners::names_fit(owner, &catalog)?;
        let db = self.open_or_join(name, shared, catalog, &plans)?;
        Ok(self.keep(name, owner, db, None))
    }

    /// The database of the plans of one owner: the driver of the entry when it is
    /// open, else a new one.
    pub(crate) fn open_or_join(
        &self,
        name: &str,
        shared: Option<Arc<Db<B::Driver, TokioPause>>>,
        catalog: Catalog,
        plans: &[Plan],
    ) -> Result<Db<B::Driver, TokioPause>, Error> {
        if let Some(other) = shared {
            let joined = other.join(catalog, plans)?;
            joined.has_keys().map_err(|text| Error::refused("bad_settings", text))?;
            return Ok(joined);
        }
        let driver = B::open(&self.inner.settings, name)?;
        let mut db = Db::new(driver, TokioPause, catalog, plans, Limits::default())?;
        let host = self.inner.host;
        db.set_log(Arc::new(move |text: &str| host.log(Level::Error, text)));
        if let Some((current, old)) = B::encryption_keys(&self.inner.settings, name) {
            let keys = Keys::parse(&current, old.as_deref())
                .map_err(|text| Error::refused("bad_settings", format!("the database entry {name:?}: {text}")))?;
            db.set_keys(keys);
        }
        db.has_keys().map_err(|text| Error::refused("bad_settings", text))?;
        Ok(db)
    }

    /// Numbers the plans and keeps them. `ddl` is given by `db.fixed/1` only.
    pub(crate) fn keep(&self, name: &str, owner: &str, db: Db<B::Driver, TokioPause>, ddl: Option<Vec<DdlStep>>) -> Reply {
        let count = u64::try_from(db.plan_count()).unwrap_or(u64::MAX);
        let mut state = self.lock();
        let first = state.plans;
        state.plans += count;
        state.loads.push(Load {
            entry: name.to_owned(),
            owner: owner.to_owned(),
            first,
            count,
            db: Arc::new(db),
            fixed: ddl.is_some(),
            ddl: ddl.unwrap_or_default(),
        });
        let numbers = (first..first + count).map(|number| Val::Int(i64::try_from(number).unwrap_or(i64::MAX)));
        Reply::Value(Val::list(numbers))
    }

    /// The models of every owner of an entry together, for the `db` command. An entry
    /// that nothing was loaded for has none.
    pub(crate) fn catalog_of(&self, name: &str) -> Catalog {
        let state = self.lock();
        owners::together(state.loads.iter().filter(|load| load.entry == name).map(|load| load.db.catalog()))
    }
}
