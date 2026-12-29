//! What the driver keeps of an `Op`: its statements, and how a broken unique rule
//! of the written model is named.

use std::sync::Arc;

use v2_db::model::{Catalog, Model};
use v2_db::names::constraint;
use v2_db::op::Op;

use crate::cypher::delete::{Delete, delete};
use crate::cypher::insert::{Insert, insert, plain_values};
use crate::cypher::stmt::{Ctx, Stmt, field_at, model_at};
use crate::cypher::update::{Update, update};
use crate::cypher::update_many::{UpdateMany, update_many};
use crate::cypher::put::{Parts, PutRow, put};
use crate::cypher::{group, names, page, read};

/// One `Op`, ready for runs.
#[derive(Debug)]
pub struct Prepared {
    pub(crate) action: Action,
    pub(crate) rules: Arc<Rules>,
}

#[derive(Debug)]
pub(crate) enum Action {
    /// One statement; its rows are the answer.
    Read(Stmt),
    /// Lock the first rows, then read the locked ones that still match.
    SelectLock { lock: Stmt, read: Stmt },
    /// Lock rows and give nothing back.
    Lock(Stmt),
    Insert(Box<Insert>),
    InsertMany(Box<Insert>),
    Update(Box<Update>),
    UpdateMany(Box<UpdateMany>),
    Delete(Box<Delete>),
    Put(Box<PutRow>),
}

impl Action {
    /// True when it changes data or holds locks, so it needs a write transaction.
    pub(crate) fn writes(&self) -> bool {
        !matches!(self, Self::Read(_))
    }
}

/// The unique rules of one label: the properties of each and its name.
#[derive(Debug, Default)]
pub(crate) struct Rules {
    pub(crate) table: Box<str>,
    /// Sorted property names and the name that `v2_db::names` gives the rule.
    pub(crate) unique: Vec<(Vec<Box<str>>, String)>,
}

fn rules_of(model: &Model) -> Result<Rules, String> {
    let name_of = |id| field_at(model, id).map(|field| field.name.clone());
    let key = name_of(model.key)?;
    let mut unique = vec![(vec![key.clone()], constraint(&model.table, &[&key], "pkey"))];
    for rule in &model.unique {
        let mut columns = rule.fields.iter().map(|id| name_of(*id)).collect::<Result<Vec<_>, _>>()?;
        // As `v2_db` names it: the tenant first, once.
        if let Some(tenant) = model.tenant.filter(|_| !rule.across_tenants) {
            let tenant = name_of(tenant)?;
            columns.retain(|column| *column != tenant);
            columns.insert(0, tenant);
        }
        let borrowed: Vec<&str> = columns.iter().map(|column| &**column).collect();
        let named = constraint(&model.table, &borrowed, "key");
        columns.sort_unstable();
        unique.push((columns, named));
    }
    Ok(Rules { table: model.table.clone(), unique })
}

/// Neo4j has no lock that skips a row that is held, and no statement that
/// changes one free row for good: a second worker would wait, not move on.
pub(crate) const NO_TAKE: &str = "Neo4j cannot run the take of a module: it cannot skip a row that another worker holds. \
    Give the module a database of PostgreSQL, MySQL, MariaDB, SQLite or MongoDB, for example [jobs] database = \"name\"";

/// Turns an `Op` into its Cypher.
///
/// # Errors
/// Neo4j cannot do it the way PostgreSQL does; the text says what to use instead.
pub(crate) fn prepare(catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
    names::check(catalog)?;
    let mut rules = Rules::default();
    let action = match op {
        Op::Select { model, fields, filter, order, limit, lock } => {
            let model = model_at(catalog, *model)?;
            if *lock {
                Action::SelectLock {
                    lock: read::select_lock(Ctx::new(catalog), model, filter, order, *limit)?,
                    read: read::locked_rows(Ctx::new(catalog), model, fields, filter, order)?,
                }
            } else {
                let mut cx = Ctx::new(catalog);
                let (text, kinds) = read::select(&mut cx, model, fields, filter, order, *limit)?;
                Action::Read(cx.finish(text, kinds))
            }
        }
        Op::Lock { model, filter } => {
            Action::Lock(read::lock(Ctx::new(catalog), model_at(catalog, *model)?, filter)?)
        }
        Op::Counts { model, filter, marks } => {
            let mut cx = Ctx::new(catalog);
            let (text, kinds) = read::counts(&mut cx, *model, filter, marks)?;
            Action::Read(cx.finish(text, kinds))
        }
        Op::Group { model, filter, by, sums, order, limit } => {
            let mut cx = Ctx::new(catalog);
            let model = model_at(catalog, *model)?;
            let (text, kinds) = group::group(&mut cx, model, filter, by, sums, order, *limit)?;
            Action::Read(cx.finish(text, kinds))
        }
        Op::Page { model, fields, filter, order, after, limit } => {
            let mut cx = Ctx::new(catalog);
            let model = model_at(catalog, *model)?;
            let (text, kinds) = page::page(&mut cx, model, fields, filter, order, after, *limit)?;
            Action::Read(cx.finish(text, kinds))
        }
        Op::Insert { model, values, owned, give } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            let (values, clocks) = plain_values(values)?;
            Action::Insert(Box::new(insert(catalog, model, &values, &clocks, owned, give, false)?))
        }
        Op::InsertMany { model, values, owned, give } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            if values.is_empty() {
                return Err("many rows need at least one field to write".into());
            }
            Action::InsertMany(Box::new(insert(catalog, model, values, &[], owned, give, true)?))
        }
        Op::Update { model, filter, set, owned, give } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            Action::Update(Box::new(update(catalog, model, filter, set, owned, give)?))
        }
        Op::UpdateMany { model, filter, key, set, owned, bump } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            Action::UpdateMany(Box::new(update_many(catalog, model, filter, *key, set, owned, *bump)?))
        }
        Op::Take { .. } => return Err(NO_TAKE.into()),
        Op::Upsert { model, values, conflict, find, guard, set, owned, give } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            let parts = Parts { values, conflict, find, guard, set, owned, give };
            Action::Put(Box::new(put(catalog, model, &parts)?))
        }
        Op::Fixed { .. } => return Err("db.fixed runs on PostgreSQL only; give the module a PostgreSQL database".into()),
        Op::Delete { model, filter } => {
            let model = model_at(catalog, *model)?;
            rules = rules_of(model)?;
            Action::Delete(Box::new(delete(catalog, model, filter)?))
        }
    };
    Ok(Prepared { action, rules: Arc::new(rules) })
}

#[cfg(test)]
mod module_steps {
    use v2_db::model::{Catalog, ModelId};
    use v2_db::op::{Filter, Op, Slot};

    #[test]
    fn a_take_is_refused_at_startup() {
        let op = Op::Take {
            model: ModelId(0),
            fields: Vec::new(),
            filter: Filter::All(Vec::new()),
            order: Vec::new(),
            limit: Slot(0),
            set: Vec::new(),
        };
        assert_eq!(super::prepare(&Catalog::default(), &op).err().as_deref(), Some(super::NO_TAKE));
    }
}
