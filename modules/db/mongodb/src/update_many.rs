//! Different values for many rows, as one `update` command with a statement for
//! each row.

use std::collections::HashSet;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Model};
use v2_db::op::{Filter, Owned, Slot};

use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::insert::words_of;
use crate::io::Link;
use crate::refs::{self, Check};
use crate::rows::MongoRows;
use crate::spec::{Coll, Key, LOCK, key, one, words_field};
use crate::assign::stored;

/// Statements of one command; the server takes 100,000 and 16 MB.
const CHUNK: usize = 1_000;

#[derive(Debug)]
pub(crate) struct UpdateMany {
    coll: Coll,
    pub filter: Cond,
    key: Key,
    key_slot: Slot,
    sets: Vec<(Key, Slot, Option<Box<str>>)>,
    checks: Vec<Check>,
    /// The version of each changed row counts up.
    bump: Option<Box<str>>,
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    filter: &Filter,
    key_slot: Slot,
    set: &[(FieldId, Slot)],
    owned: &[Owned],
    bump: Option<FieldId>,
) -> Result<UpdateMany, String> {
    let filter = compiler.filter(model, filter)?;
    let mut sets = Vec::with_capacity(set.len());
    for (id, slot) in set {
        let found = crate::spec::field(model, *id)?;
        if *id == model.key {
            return Err(format!("{}.{} is the key; it cannot be changed", model.name, found.name));
        }
        sets.push((Key::of(found), *slot, found.searchable.then(|| words_field(&found.name))));
    }
    if sets.is_empty() {
        return Err("an update needs a field to set".into());
    }
    let checks = refs::prepare(compiler, model, set, owned, true)?;
    Ok(UpdateMany {
        coll: Coll::new(&model.table),
        filter,
        key: key(model, model.key)?,
        key_slot,
        sets,
        checks,
        bump: bump.map(|id| crate::spec::field(model, id).map(|found| found.name.as_ref().into())).transpose()?,
    })
}

/// The count of a reply, and the first error in it: `ok: 1` can carry errors.
fn outcome(reply: &Document) -> Result<u64, Fault> {
    if let Ok(errors) = reply.get_array("writeErrors")
        && let Some(Bson::Document(first)) = errors.first()
    {
        let code = first.get_i32("code").unwrap_or(0);
        return Err(crate::fault::of_code(code, first.get_str("errmsg").unwrap_or("")));
    }
    if let Ok(concern) = reply.get_document("writeConcernError") {
        return Err(Fault::Unavailable(concern.to_string()));
    }
    let found = reply
        .get_i32("n")
        .map(i64::from)
        .or_else(|_| reply.get_i64("n"))
        .map_err(|_| Fault::Broken("an update gave no count".into()))?;
    u64::try_from(found).map_err(|_| Fault::Broken("an update gave no count".into()))
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &UpdateMany,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let Some(keys) = fill::items(values, plan.key_slot)? else {
        return Ok(MongoRows::changed(0));
    };
    let lists = plan
        .sets
        .iter()
        .map(|(_, slot, _)| {
            fill::items(values, *slot)?
                .filter(|list| list.len() == keys.len())
                .ok_or_else(|| Fault::Broken("the lists of one update differ in length".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    refs::check(link, &plan.checks, values, subs).await?;
    let base = fill::filter(&plan.filter, values, subs)?;
    let mut seen = HashSet::with_capacity(keys.len());
    let mut statements = Vec::with_capacity(keys.len());
    for (row, picked) in keys.iter().enumerate() {
        // `k = NULL` matches no row in SQL.
        if picked.is_null() {
            continue;
        }
        let only = fill::equal(&plan.key, picked)?;
        // SQL writes such a row once, with one of the two values: refuse to guess.
        if !seen.insert(only.to_string()) {
            return Err(Fault::Form("two rows of one update have the same key".into()));
        }
        let mut set = Document::new();
        for ((to, _, words), list) in plan.sets.iter().zip(&lists) {
            set.insert(&*to.name, stored(to, &list[row])?);
            if let Some(words) = words {
                set.insert(&**words, words_of(&list[row]));
            }
        }
        let mut counted = one(LOCK, 1);
        if let Some(version) = &plan.bump {
            counted.insert(&**version, 1);
        }
        statements.push(Bson::Document(doc! {
            "q": { "$and": [base.clone(), only] },
            "u": { "$set": set, "$inc": counted },
            "multi": false,
        }));
    }
    let mut changed = 0;
    let mut statements = statements.into_iter().peekable();
    while statements.peek().is_some() {
        let chunk: Vec<Bson> = statements.by_ref().take(CHUNK).collect();
        let reply = link
            .command(doc! { "update": &*plan.coll.name, "updates": chunk, "ordered": true })
            .await?;
        changed += outcome(&reply)?;
    }
    Ok(MongoRows::changed(changed))
}
