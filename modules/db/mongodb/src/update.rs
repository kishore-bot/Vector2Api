//! `change` and `save`: the rows of the filter get their new values.

use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Model};
use v2_db::op::{Owned, Put};

use crate::assign::Changes;
use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::io::{Ask, Link};
use crate::refs::{self, Check};
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, Key, MAX_KEYS, columns, key, one, projection};

#[derive(Debug)]
pub(crate) struct Update {
    coll: Coll,
    pub filter: Cond,
    changes: Changes,
    checks: Vec<Check>,
    /// The columns that come back, with their projection.
    give: Option<(Columns, Document)>,
    key: Key,
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    filter: &v2_db::op::Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<Update, String> {
    let filter = compiler.filter(model, filter)?;
    if set.is_empty() {
        return Err("an update needs a field to set".into());
    }
    let changes = Changes::prepare(model, set)?;
    let checks = refs::prepare(compiler, model, &v2_db::compile::slots_of(set), owned, false)?;
    let give = if give.is_empty() {
        None
    } else {
        let found = columns(model, give)?;
        let wanted = found.projection();
        Some((found, wanted))
    };
    Ok(Update {
        coll: Coll::new(&model.table),
        filter,
        changes,
        checks,
        give,
        key: key(model, model.key)?,
    })
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Update,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    refs::check(link, &plan.checks, values, subs).await?;
    let change = plan.changes.update(values)?;
    let filter = fill::filter(&plan.filter, values, subs)?;
    let coll = plan.coll.get(link.db);
    let Some((columns, wanted)) = &plan.give else {
        return link.update(coll, filter, change).await.map(MongoRows::changed);
    };
    // The filter may not match after the change, so the keys are read first.
    let name = &*plan.key.name;
    let ask = Ask {
        projection: projection([name]),
        limit: Some(MAX_KEYS as i64 + 1),
        ..Ask::default()
    };
    let found = link.find(coll, filter, ask).await?;
    if found.len() > MAX_KEYS {
        return Err(Fault::Form(format!("more than {MAX_KEYS} rows to change")));
    }
    let mut keys = Vec::with_capacity(found.len());
    for document in &found {
        let raw = document
            .get(name)
            .ok()
            .flatten()
            .ok_or_else(|| Fault::Form("a stored row has no key".into()))?;
        keys.push(Bson::try_from(raw).map_err(|_| Fault::Form("a stored key is damaged".into()))?);
    }
    if keys.is_empty() {
        return Ok(MongoRows::documents(Vec::new(), Arc::clone(columns)));
    }
    let picked = one(name, doc! { "$in": keys });
    link.update(coll, picked.clone(), change).await?;
    let ask = Ask { projection: wanted.clone(), ..Ask::default() };
    let documents = link.find(coll, picked, ask).await?;
    Ok(MongoRows::documents(documents, Arc::clone(columns)))
}
