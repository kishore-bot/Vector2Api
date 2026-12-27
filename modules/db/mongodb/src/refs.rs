//! The links that a write sets. MongoDB has no foreign keys, so every written
//! link is looked up here, and the row it points to is locked: a delete of that
//! row and this write then conflict, and one of them starts again.

use std::collections::BTreeSet;

use mongodb::bson::Bson;

use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Model};
use v2_db::op::{Filter, Owned, Slot};
use v2_db::plan::Sign;

use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::io::Link;
use crate::spec::{Coll, Key, field, key};
use crate::value;

#[derive(Debug)]
pub(crate) struct Check {
    coll: Coll,
    filter: Cond,
    /// The kind of the key that the link holds.
    key: Key,
    /// The written field, for the message.
    name: Box<str>,
    slot: Slot,
    many: bool,
}

/// The checks of one write: the owner rules of the engine, and for links to
/// models without a tenant (a foreign key in SQL) a look for the key.
pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    written: &[(FieldId, Slot)],
    owned: &[Owned],
    many: bool,
) -> Result<Vec<Check>, String> {
    let mut checks = Vec::new();
    for (id, slot) in written {
        let found = field(model, *id)?;
        let Some(reference) = found.refers else { continue };
        let target = compiler.model(reference.model)?;
        let target_key = key(target, target.key)?;
        let filter = match owned.iter().find(|rule| rule.field == *id) {
            Some(rule) => compiler.filter(target, &rule.filter)?,
            None if many => compiler.filter(target, &Filter::In { field: target.key, slot: *slot })?,
            None => compiler.filter(
                target,
                &Filter::Compare { field: target.key, sign: Sign::Equal, slot: *slot },
            )?,
        };
        checks.push(Check {
            coll: Coll::new(&target.table),
            filter,
            key: target_key,
            name: found.name.clone(),
            slot: *slot,
            many,
        });
    }
    if owned.iter().any(|rule| !written.iter().any(|(id, _)| *id == rule.field)) {
        return Err("an owner rule names a field that is not written".into());
    }
    Ok(checks)
}

/// The different keys that the values of a link point to. Empty links have none.
fn targets(check: &Check, values: &[Datum]) -> Result<BTreeSet<String>, Fault> {
    let items = if check.many {
        fill::items(values, check.slot)?.unwrap_or_default()
    } else {
        std::slice::from_ref(fill::slot(values, check.slot)?)
    };
    items
        .iter()
        .filter(|item| !item.is_null())
        .map(|item| value::bson(check.key.kind, item).map(|key| key.to_string()))
        .collect()
}

/// Locks the rows that the links point to; a link to no row is `Missing`.
/// `subs` are the values of the subqueries: a rule of `only` on the target of a
/// link may ask for rows of another collection.
pub(crate) async fn check(link: &mut Link<'_>, checks: &[Check], values: &[Datum], subs: &[Vec<Bson>]) -> Result<(), Fault> {
    let targets = checks.iter().map(|item| targets(item, values)).collect::<Result<Vec<_>, _>>()?;
    // All rows of all checks at once, before the first command: see `queue`.
    if let Some(turn) = link.turn.as_mut() {
        let rows = checks
            .iter()
            .zip(&targets)
            .flat_map(|(item, keys)| keys.iter().map(|key| (item.coll.name.clone(), key.clone())))
            .collect();
        turn.wait(rows).await;
    }
    for (item, keys) in checks.iter().zip(&targets) {
        if keys.is_empty() {
            continue;
        }
        let filter = fill::filter(&item.filter, values, subs)?;
        if crate::read::lock(link, &item.coll, filter).await? < keys.len() as u64 {
            return Err(Fault::Missing { field: item.name.to_string() });
        }
    }
    Ok(())
}
