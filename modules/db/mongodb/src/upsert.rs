//! `put`: the row that has the same values in `on` is changed; when there is
//! none, it is added. The unique index of `on` (made by `vector2 db create`) is
//! what keeps two callers from both adding: the second gets a duplicate key, and
//! the whole transaction is run again, which then finds the row.

use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Model};
use v2_db::names::constraint;
use v2_db::op::{Filter, Owned, Put};

use crate::assign::Changes;
use crate::compile::Compiler;
use crate::cond::Cond;
use crate::insert::{self, Insert};
use crate::io::{Ask, Link};
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, columns, key, projection};
use crate::fill;

#[derive(Debug)]
pub(crate) struct Upsert {
    coll: Coll,
    find: Cond,
    guard: Cond,
    changes: Changes,
    insert: Insert,
    give: Columns,
    wanted: Document,
    /// The unique rule of `on`, as the core names it.
    rule: String,
}

pub(crate) struct Parts<'o> {
    pub values: &'o [(FieldId, Put)],
    pub conflict: &'o [FieldId],
    pub find: &'o Filter,
    pub guard: &'o Filter,
    pub set: &'o [(FieldId, Put)],
    pub owned: &'o [Owned],
    pub give: &'o [FieldId],
}

pub(crate) fn prepare(compiler: &mut Compiler<'_>, model: &Model, parts: &Parts<'_>) -> Result<Upsert, String> {
    let names = parts
        .conflict
        .iter()
        .map(|id| key(model, *id).map(|found| found.name))
        .collect::<Result<Vec<_>, _>>()?;
    if names.is_empty() {
        return Err("a put needs the unique rule that picks the row".into());
    }
    let borrowed: Vec<&str> = names.iter().map(|name| &**name).collect();
    let kind = if parts.conflict == [model.key] { "pkey" } else { "key" };
    let find = compiler.filter(model, parts.find)?;
    let guard = compiler.filter(model, parts.guard)?;
    let insert = insert::prepare(compiler, model, parts.values, parts.owned, parts.give, false)?;
    let give = columns(model, parts.give)?;
    let wanted = give.projection();
    Ok(Upsert {
        coll: Coll::new(&model.table),
        find,
        guard,
        changes: Changes::prepare(model, parts.set)?,
        insert,
        give,
        wanted,
        rule: constraint(&model.table, &borrowed, kind),
    })
}

/// `renames` are the index names of 1.0.0 with the names of their rules.
pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Upsert,
    values: &[Datum],
    subs: &[Vec<Bson>],
    renames: &[(String, String)],
) -> Result<MongoRows, Fault> {
    let find = fill::filter(&plan.find, values, subs)?;
    let guard = fill::filter(&plan.guard, values, subs)?;
    let coll = plan.coll.get(link.db);
    let both = doc! { "$and": [find.clone(), guard] };
    let change = plan.changes.update(values)?;
    if let Some(row) = link.change_one(coll, both, change, plan.wanted.clone()).await? {
        plan.insert.check(link, values, subs).await?;
        return Ok(MongoRows::documents(vec![row], Arc::clone(&plan.give)).added(false));
    }
    // A row that the tenant or deleted rule hides is never changed or given.
    let ask = Ask { projection: projection([]), limit: Some(1), ..Ask::default() };
    if !link.find(coll, find, ask).await?.is_empty() {
        return Err(Fault::Taken { rule: plan.rule.clone() });
    }
    match insert::run(link, &plan.insert, values, subs).await {
        Ok(rows) => Ok(rows.added(true)),
        Err(fault) => Err(lost_race(fault, &plan.rule, renames)),
    }
}

/// A duplicate key of the rule of `on` means that another caller added the row
/// first. The server has ended the transaction, so the core starts it again
/// (`Contended`), and then the row is there. In a transaction of the app the
/// caller gets "busy" and runs its work again.
fn lost_race(fault: Fault, rule_of_on: &str, renames: &[(String, String)]) -> Fault {
    let Fault::Taken { rule } = fault else { return fault };
    let known = renames.iter().find(|(old, _)| *old == rule).map_or(&rule, |(_, new)| new);
    if known == rule_of_on {
        Fault::Contended(format!("another caller added the same row ({rule})"))
    } else {
        Fault::Taken { rule }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_duplicate_of_the_rule_of_on_is_tried_again() {
        let taken = |rule: &str| Fault::Taken { rule: rule.into() };
        let renames = [("old_1".to_owned(), "t_a_key".to_owned())];
        for rule in ["t_a_key", "old_1"] {
            assert!(matches!(lost_race(taken(rule), "t_a_key", &renames), Fault::Contended(_)));
        }
        assert_eq!(lost_race(taken("t_b_key"), "t_a_key", &renames), taken("t_b_key"));
        assert_eq!(lost_race(Fault::TooSlow, "t_a_key", &renames), Fault::TooSlow);
    }
}
