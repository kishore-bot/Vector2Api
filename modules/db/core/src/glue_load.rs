//! `db.load/1`: the models and plans of one owner join an entry. The first owner
//! opens the driver; the others share it, its pool and its transactions.

use std::sync::{Arc, PoisonError};

use v2_sdk::{Error, Level, Reply, Val};

use crate::audit;
use crate::backend::Backend;
use crate::cache::{self, Cache};
use crate::cells::{fields, ids, int, list, option, parts, text};
use crate::db::{Db, Limits};
use crate::driver::Driver;
use crate::decode;
use crate::fixed::DdlStep;
use crate::glue::{Glue, Load, TokioPause};
use crate::model::{Catalog, ModelId};
use crate::owners;
use crate::person::{self, Person};
use crate::plan::Plan;
use crate::rules::{self, named_table, shows_deleted, Rules};
use crate::seal::Keys;
use crate::sweep_once::ONCE_TABLE;
use std::collections::BTreeSet;

const AT: &str = "db.glue";

impl<B: Backend> Glue<B> {
    /// `db.load/1`: `[entry, catalog, plans, owner]`, with `""` as the owner for the
    /// app, and for the app as a fifth value the rules of `only`
    /// ([`crate::rules::decode`]) or NULL, and as a sixth `[[plan, seconds], ...]`
    /// for `@cached`, each plan by its place in `plans`, as a seventh the marks of
    /// personal data ([`crate::person`]), as an eighth the audited models, and as a
    /// ninth the names of the `replica=True` reads of tables with a tenant. Gives the
    /// plan numbers.
    /// It runs at startup only.
    ///
    /// # Errors
    /// The owner is loaded already, a table name is not allowed, or a plan is wrong.
    pub fn load(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, items.len().clamp(4, 11), AT)?;
        let name = text(&f[0], AT)?;
        let owner = text(&f[3], AT)?;
        if !owner.is_empty() {
            decode::tenant_said(&f[1])?;
        }
        let (catalog, plans) = decode::load(&f[1], &f[2])?;
        let mut rules = match f.get(4).and_then(option) {
            Some(raw) if owner.is_empty() => rules::decode(raw)?,
            Some(_) => return Err(Error::refused("E_VALIDATION", "only is for the models of the app: a table of a module has no rules")),
            None => Rules::default(),
        };
        if let Some(raw) = f.get(9).filter(|_| owner.is_empty()) {
            rules.views = list(raw, AT)?.iter().map(|one| view(one, AT)).collect::<Result<Vec<_>, _>>()?.into();
        }
        if let Some(raw) = f.get(10).filter(|_| owner.is_empty() && B::REFERS) {
            // A text says why one of those models cannot be read.
            if let Val::Text(why) = raw {
                return Err(Error::refused("E_VALIDATION", why.to_string()));
            }
            rules.referring = Some(Arc::new(crate::decode_model::catalog(raw)?));
        }
        let ruled: Vec<Arc<str>> = rules
            .picked(rules.all())
            .filter_map(|rule| catalog.models.get(usize::from(rule.model.0)))
            .map(|model| Arc::from(&*model.table))
            .collect();
        let _one_at_a_time = self.inner.loading.lock().unwrap_or_else(PoisonError::into_inner);
        // What the entry holds already: one database to join, and the other tables.
        let shared = {
            let state = self.lock();
            if state.sealed.contains(name) {
                return Err(Error::refused("E_CONFLICT", "load the catalog before its startup security check"));
            }
            let mut shared = None;
            for load in state.loads.iter().filter(|load| load.entry == name) {
                if load.owner == owner && !load.fixed {
                    return Err(Error::refused("E_CONFLICT", format!("the entry {name:?} is loaded already")));
                }
                fixed_names_no_ruled_table(&load.owner, &load.texts, &ruled)?;
                if load.db.driver.tenant_scoped() {
                    unbound_names_no_tenant_table(&load.owner, &load.unbound, owner, &catalog)?;
                }
                if load.owner != owner {
                    fixed_hides_deleted(&load.owner, &load.texts, &catalog)?;
                }
                owners::no_table_twice(&load.owner, load.db.catalog(), owner, &catalog)?;
                shared = Some(Arc::clone(&load.db));
            }
            shared
        };
        owners::names_fit(owner, &catalog)?;
        if owner.is_empty() && !B::ONCE && catalog.models.iter().any(|model| &*model.table == ONCE_TABLE) {
            let text = format!(
                "@command(once=True) does not work on {}: keep the writes of such a command in PostgreSQL, \
                 SQLite or MySQL, or remove once=True",
                B::NAME
            );
            return Err(Error::refused("E_VALIDATION", text));
        }
        let mut marked = BTreeSet::new();
        if let Some(raw) = f.get(7).filter(|_| owner.is_empty()) {
            marked.extend(ids(raw, AT)?.into_iter().map(ModelId));
        }
        if !marked.is_empty() && !B::AUDIT {
            let text = format!("audit=True does not work on {}: keep audited models in PostgreSQL, or remove audit=True", B::NAME);
            return Err(Error::refused("E_VALIDATION", text));
        }
        let (mut audit, mut steps) = (None, Vec::new());
        // Also with nothing marked: triggers of an earlier version are taken away.
        if owner.is_empty() && B::AUDIT && !catalog.models.is_empty() {
            let people = match f.get(6) {
                Some(raw) if !marked.is_empty() => person::removed_fields(&catalog, raw)?,
                _ => Vec::new(),
            };
            let (found, step) = audit::build(&catalog, &marked, &people).map_err(|why| Error::refused("E_VALIDATION", why))?;
            audit = found;
            steps.push(step);
        }
        if owner.is_empty() {
            steps.extend(B::own_steps(&self.inner.settings, name, &catalog)?);
        }
        let mut db = self.open_or_join(name, shared, catalog, &plans, &rules, audit.as_ref())?;
        for text in db.unsealed_guesses() {
            self.inner.host.log(Level::Warn, &text);
        }
        if let Some(raw) = f.get(8).filter(|_| db.driver.tenant_scoped()) {
            let names = list(raw, AT)?.iter().map(|name| text(name, AT)).collect::<Result<Vec<_>, _>>()?;
            self.say_unused_replica(&names);
        }
        if let Some(kept) = f.get(5) {
            for pair in list(kept, AT)? {
                let pair = fields(pair, 2, AT)?;
                let plan = usize::try_from(int(&pair[0], AT)?).unwrap_or(usize::MAX);
                db.keep_answers(plan, int(&pair[1], AT)?)
                    .map_err(|error| Error::refused("E_VALIDATION", error.to_string()))?;
            }
        }
        let person = match f.get(6) {
            Some(raw) if owner.is_empty() => Some(Arc::new(Person::build_audited(&db, name, raw, audit.as_ref())?)),
            _ => None,
        };
        Ok(self.keep(name, owner, db, (false, steps), (ruled, Vec::new(), Vec::new()), person))
    }

    /// `replica=True` on a read of a table with a tenant does nothing beside row
    /// security, which binds the tenant in a transaction of the primary.
    fn say_unused_replica(&self, names: &[&str]) {
        if !names.is_empty() {
            let text = format!(
                "vector2: replica=True has no effect with row_security = true, for {}: reads of tables with a \
                 tenant go to the primary. Remove replica=True there, or turn row_security off",
                names.join(", ")
            );
            self.inner.host.log(Level::Warn, &text);
        }
    }

    /// The database of the plans of one owner: the driver of the entry when it is
    /// open, else a new one.
    pub(crate) fn open_or_join(
        &self,
        name: &str,
        shared: Option<Arc<Db<B::Driver, TokioPause>>>,
        catalog: Catalog,
        plans: &[Plan],
        rules: &Rules,
        audit: Option<&audit::Audit>,
    ) -> Result<Db<B::Driver, TokioPause>, Error> {
        if let Some(other) = shared {
            let joined = other.join_audited(catalog, plans, rules, audit)?;
            joined.has_keys().map_err(|text| Error::refused("bad_settings", text))?;
            return Ok(joined);
        }
        let driver = B::open_for_host(&self.inner.settings, name, self.inner.host)?;
        let bytes = cache::budget(B::cache_bytes(&self.inner.settings, name).as_deref())
            .map_err(|text| Error::refused("bad_settings", format!("the database entry {name:?}: {text}")))?;
        let limits = Limits { statement: driver.statement(), ..Limits::default() };
        let mut db = Db::new_audited(driver, TokioPause, catalog, plans, rules, audit, limits)?;
        db.set_cache_bytes(bytes);
        db.entry = name.into();
        let host = self.inner.host;
        db.set_log(Arc::new(move |level: Level, text: &str| host.log(level, text)));
        if let Some((current, old)) = B::encryption_keys(&self.inner.settings, name) {
            let keys = Keys::parse(&current, old.as_deref())
                .map_err(|text| Error::refused("bad_settings", format!("the database entry {name:?}: {text}")))?;
            db.set_keys(keys);
        }
        db.has_keys().map_err(|text| Error::refused("bad_settings", text))?;
        if let Some(shared) = self.inner.shared.get() {
            db.cache.share_with(Arc::clone(shared), name);
        }
        Ok(db)
    }

    /// Numbers the plans and keeps them. `ddl` is given by `db.fixed/1` only.
    pub(crate) fn keep(
        &self,
        name: &str,
        owner: &str,
        db: Db<B::Driver, TokioPause>,
        (fixed, ddl): (bool, Vec<DdlStep>),
        (ruled, texts, unbound): Guarded,
        person: Option<Arc<Person<B::Driver>>>,
    ) -> Reply {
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
            fixed,
            ddl,
            ruled,
            texts,
            unbound,
            person,
        });
        let numbers = (first..first + count).map(|number| Val::Int(i64::try_from(number).unwrap_or(i64::MAX)));
        Reply::Value(Val::list(numbers))
    }

    /// The caches of the entry; its owners share one.
    pub(crate) fn caches_of(&self, name: &str) -> Vec<Arc<Cache>> {
        let state = self.lock();
        state.loads.iter().filter(|load| load.entry == name).map(|load| Arc::clone(&load.db.cache)).collect()
    }

    /// Closes model registration before the database checks these exact tables: the
    /// models of the app and their steps.
    pub(crate) fn own_for_ready(&self, name: &str) -> (Catalog, Vec<DdlStep>) {
        let _loading = self.inner.loading.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.lock();
        state.sealed.insert(name.to_owned());
        let app = state.loads.iter().find(|load| load.entry == name && load.owner.is_empty() && !load.fixed);
        app.map(|load| (load.db.catalog().clone(), load.ddl.clone())).unwrap_or_default()
    }

    /// The models of every owner of an entry together, for the `db` command. An entry
    /// that nothing was loaded for has none.
    pub(crate) fn catalog_of(&self, name: &str) -> Catalog {
        let state = self.lock();
        owners::together(state.loads.iter().filter(|load| load.entry == name).map(|load| load.db.catalog()))
    }
}

/// The ruled tables of a load, its fixed texts, and the texts of them that have
/// no tenant, with their numbers.
pub(crate) type Guarded = (Vec<Arc<str>>, Vec<String>, Vec<(usize, String)>);

/// Reads of `@db` leave out rows that are only marked as deleted. Fixed SQL does it
/// itself, so a text that names such a table must name the column too.
pub(crate) fn fixed_hides_deleted(owner: &str, texts: &[String], catalog: &Catalog) -> Result<(), Error> {
    for (at, sql) in texts.iter().enumerate() {
        if let Some((model, column)) = shows_deleted(sql, catalog) {
            let message = format!(
                "statement {at} of the fixed SQL of {owner} would show deleted rows: {} marks them in {column}, which the \
                 statement does not name. Give the module this column (for [geo.NAME]: deleted = \"{column}\")",
                model.name
            );
            return Err(Error::refused("E_VALIDATION", message));
        }
    }
    Ok(())
}

/// Fixed SQL takes no condition, so it may not name a table with a rule of `only`.
pub(crate) fn fixed_names_no_ruled_table(owner: &str, texts: &[String], ruled: &[Arc<str>]) -> Result<(), Error> {
    for (at, sql) in texts.iter().enumerate() {
        if let Some(table) = named_table(sql, ruled) {
            let message = format!(
                "statement {at} of the fixed SQL of {owner} names the table {table}, which has a rule with only; fixed SQL takes no condition"
            );
            return Err(Error::refused("E_VALIDATION", message));
        }
    }
    Ok(())
}

/// With row security the database shows the rows of a tenant only to a call that
/// binds one. `unbound` are the statements that say they belong to no tenant, with
/// their numbers: on such a table they would read no row and say nothing. `of`
/// owns the catalog: only the tables of the app (`""`) have a policy.
pub(crate) fn unbound_names_no_tenant_table(
    owner: &str,
    unbound: &[(usize, String)],
    of: &str,
    catalog: &Catalog,
) -> Result<(), Error> {
    if !of.is_empty() {
        return Ok(());
    }
    // The keys of `once` are the engine's, as for the tenant of a plan.
    let tables: Vec<Arc<str>> = catalog
        .models
        .iter()
        .filter(|model| model.tenant.is_some() && &*model.table != ONCE_TABLE)
        .map(|model| Arc::from(&*model.table))
        .collect();
    for (at, sql) in unbound {
        if let Some(table) = named_table(sql, &tables) {
            let message = format!(
                "statement {at} of the fixed SQL of {owner} names the table {table}, whose rows belong to tenants, and says it has none. With row_security it would read no row: write :tenant in it"
            );
            return Err(Error::refused("E_VALIDATION", message));
        }
    }
    Ok(())
}

/// `[name, fields]` of one class.
fn view(raw: &Val, at: &str) -> crate::error::Res<crate::compile::View> {
    let pair = fields(raw, 2, at)?;
    let names = list(&pair[1], at)?.iter().map(|name| text(name, at).map(Box::from));
    Ok(crate::compile::View { name: text(&pair[0], at)?.into(), fields: names.collect::<crate::error::Res<_>>()? })
}

#[cfg(test)]
mod unbound_tests {
    use super::*;
    use crate::model::{Field, FieldId, Kind, Model};

    fn catalog(tenant: Option<FieldId>) -> Catalog {
        let field = |name: &str| Field {
            name: name.into(),
            kind: Kind::Text,
            nullable: false,
            made: None,
            default: None,
            refers: None,
            encrypted: false,
            searchable: false,
            max_bytes: 0,
            shape: None,
        };
        let model = Model {
            name: "Order".into(),
            table: "orders".into(),
            fields: vec![field("id"), field("tenant")],
            key: FieldId(0),
            tenant,
            version: None,
            deleted: None,
            unique: Vec::new(),
            index: Vec::new(),
        };
        Catalog { models: vec![model] }
    }

    #[test]
    fn a_statement_of_no_tenant_may_not_read_a_table_of_tenants() {
        let of_tenants = catalog(Some(FieldId(1)));
        let text = |sql: &str| [(3, sql.to_owned())];
        let refused = unbound_names_no_tenant_table("geo", &text("SELECT id FROM Orders"), "", &of_tenants);
        let message = refused.expect_err("refused").message().to_owned();
        assert!(message.contains("statement 3") && message.contains("geo") && message.contains(":tenant"), "{message}");
        assert!(unbound_names_no_tenant_table("geo", &text("SELECT id FROM v2_own"), "", &of_tenants).is_ok());
        assert!(unbound_names_no_tenant_table("geo", &text("SELECT id FROM orders"), "", &catalog(None)).is_ok());
        // A module's own table has no policy: its statement reads every row.
        assert!(unbound_names_no_tenant_table("geo", &text("SELECT id FROM orders"), "geo", &of_tenants).is_ok());
    }
}
