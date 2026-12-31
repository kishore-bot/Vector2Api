//! `change` and `save`: the rows of the filter get their new values.

use std::sync::Arc;

use mongodb::bson::raw::RawDocumentBuf;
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
    tenant: Option<Key>,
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
        tenant: model.tenant.map(|id| key(model, id)).transpose()?,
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
    let tenant = plan.tenant.as_ref().map(|field| &*field.name);
    let ask = Ask {
        projection: projection([name].into_iter().chain(tenant)),
        limit: Some(MAX_KEYS as i64 + 1),
        ..Ask::default()
    };
    let found = link.find(coll, filter, ask).await?;
    if found.len() > MAX_KEYS {
        return Err(Fault::Form(format!("more than {MAX_KEYS} rows to change")));
    }
    if found.is_empty() {
        return Ok(MongoRows::documents(Vec::new(), Arc::clone(columns)));
    }
    let picked = picked(name, tenant, &found)?;
    link.update(coll, picked.clone(), change).await?;
    let ask = Ask { projection: wanted.clone(), ..Ask::default() };
    let documents = link.find(coll, picked, ask).await?;
    Ok(MongoRows::documents(documents, Arc::clone(columns)))
}

/// The rows that were found, by their keys and their tenant: a row of another
/// tenant with the same key is never one of them.
fn picked(key: &str, tenant: Option<&str>, found: &[RawDocumentBuf]) -> Result<Document, Fault> {
    let value = |document: &RawDocumentBuf, field: &str| {
        let raw = document.get(field).ok().flatten();
        raw.map(Bson::try_from).transpose().map_err(|_| Fault::Form("a stored value is damaged".into()))
    };
    let mut keys = Vec::with_capacity(found.len());
    let mut tenants: Vec<Bson> = Vec::new();
    for document in found {
        keys.push(value(document, key)?.ok_or_else(|| Fault::Form("a stored row has no key".into()))?);
        if let Some(field) = tenant {
            let owner = value(document, field)?.unwrap_or(Bson::Null);
            if !tenants.contains(&owner) {
                tenants.push(owner);
            }
        }
    }
    let mut picked = one(key, doc! { "$in": keys });
    if let Some(field) = tenant {
        picked.insert(field, doc! { "$in": tenants });
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use mongodb::bson::rawdoc;

    use super::*;

    #[test]
    fn the_rows_that_were_found_are_changed_by_key_and_tenant() {
        let found = [rawdoc! { "id": 1, "tenant_id": "one" }, rawdoc! { "id": 2, "tenant_id": "one" }];
        let wanted = doc! { "id": { "$in": [1, 2] }, "tenant_id": { "$in": ["one"] } };
        assert_eq!(picked("id", Some("tenant_id"), &found).ok(), Some(wanted));
        assert_eq!(picked("id", None, &found).ok(), Some(doc! { "id": { "$in": [1, 2] } }));
    }
}
