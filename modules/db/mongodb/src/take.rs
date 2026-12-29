//! `take`: free rows are changed one at a time with `findOneAndUpdate`, which
//! picks and changes a row in one step. The candidates are read first, in the
//! asked order then by key; a row that no longer fits when its turn comes is
//! left out. No row is taken twice in one call.
//!
//! What "held by another worker" means here: MongoDB has no `SKIP LOCKED`.
//! Without a transaction (the usual way, see `runs_alone`) each row is changed
//! for good at once, so another worker sees it changed and leaves it out. A row
//! that an open transaction has written cannot be left out: alone, the command
//! waits for that transaction to end; inside a transaction, the write conflict
//! ends the whole transaction (`Contended`), which the engine runs again when it
//! is the transaction of the call.

use std::sync::Arc;
use std::time::Duration;

use mongodb::bson::raw::RawDocumentBuf;
use mongodb::bson::{Bson, Document, doc};
use tokio::time::Instant;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Model};
use v2_db::op::{Filter, Put, Slot};
use v2_db::plan::Order;

use crate::assign::Changes;
use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::io::{Ask, Link};
use crate::order::Sorting;
use crate::read;
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, columns, one};

/// How often candidates are read again when other workers took some of them.
const PASSES: usize = 3;

#[derive(Debug)]
pub(crate) struct Take {
    coll: Coll,
    pub filter: Cond,
    sorting: Sorting,
    limit: Slot,
    changes: Changes,
    give: Columns,
    wanted: Document,
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    limit: Slot,
    set: &[(FieldId, Put)],
) -> Result<Take, String> {
    let filter = compiler.filter(model, filter)?;
    if set.is_empty() {
        return Err("say what to change: a take needs at least one field".into());
    }
    let mut full = order.to_vec();
    if !full.iter().any(|item| item.field == model.key) {
        full.push(Order { field: model.key, down: false });
    }
    let give = columns(model, fields)?;
    let wanted = give.projection();
    Ok(Take {
        coll: Coll::new(&model.table),
        filter,
        sorting: read::sorting(model, &full)?,
        limit,
        changes: Changes::prepare(model, set)?,
        give,
        wanted,
    })
}

/// The candidates of a take with a nullable field in its order: the filter, the
/// flags of the empty values, the sort, and only the `_id` of each row.
fn computed(filter: Document, flags: &Document, sort: &Document, limit: i64) -> Vec<Document> {
    vec![
        one("$match", filter),
        one("$addFields", flags.clone()),
        one("$sort", sort.clone()),
        one("$limit", limit),
        doc! { "$project": { "_id": 1 } },
    ]
}

/// The `_id` of the rows that fit now, in the order of the take.
async fn ids(link: &mut Link<'_>, plan: &Take, filter: Document, limit: i64) -> Result<Vec<Bson>, Fault> {
    let coll = plan.coll.get(link.db);
    let found = match &plan.sorting {
        Sorting::Plain(sort) => {
            let ask = Ask { projection: doc! { "_id": 1 }, sort: sort.clone(), limit: Some(limit) };
            link.find(coll, filter, ask).await?
        }
        Sorting::Computed { flags, sort } => link.aggregate(coll, computed(filter, flags, sort, limit)).await?,
    };
    found
        .iter()
        .map(|document| {
            let damaged = || Fault::Form("a stored row has a damaged _id".into());
            let raw = document.get("_id").map_err(|_| damaged())?.ok_or_else(damaged)?;
            Bson::try_from(raw).map_err(|_| damaged())
        })
        .collect()
}

/// No row that was tried already, so none is taken twice.
fn unseen(filter: &Document, seen: &[Bson]) -> Document {
    if seen.is_empty() {
        return filter.clone();
    }
    doc! { "$and": [filter.clone(), { "_id": { "$nin": seen.to_vec() } }] }
}

/// The filter of the change of one candidate: the whole filter again, for the row
/// may have changed since it was read.
fn picked(id: &Bson, filter: &Document) -> Document {
    doc! { "$and": [{ "_id": id.clone() }, filter.clone()] }
}

/// Takes rows into `taken` until the limit, the last candidate or `until`.
async fn fill_up(
    link: &mut Link<'_>,
    plan: &Take,
    values: &[Datum],
    filter: &Document,
    limit: i64,
    until: Instant,
    taken: &mut Vec<RawDocumentBuf>,
) -> Result<(), Fault> {
    let mut seen: Vec<Bson> = Vec::new();
    let whole = link.limit;
    for _ in 0..PASSES {
        let left = limit - i64::try_from(taken.len()).unwrap_or(i64::MAX);
        if left <= 0 {
            break;
        }
        // Once a row is stored, a read too must end in time.
        link.limit = match time_left(until, Instant::now()) {
            _ if taken.is_empty() => whole,
            Some(rest) => rest,
            None => return Ok(()),
        };
        let found = ids(link, plan, unseen(filter, &seen), left).await?;
        let mut missed = false;
        for id in found {
            // A lone change that waits for an open transaction must end before
            // the statement does: else the rows that are stored are lost.
            let Some(rest) = time_left(until, Instant::now()) else { return Ok(()) };
            link.limit = rest;
            let change = plan.changes.update(values)?;
            let coll = plan.coll.get(link.db);
            match link.change_one(coll, picked(&id, filter), change, plan.wanted.clone()).await? {
                Some(row) => taken.push(row),
                None => missed = true,
            }
            seen.push(id);
        }
        // Every candidate was free: there are no more, or the limit is reached.
        if !missed {
            break;
        }
    }
    Ok(())
}

/// What a change may still take, or nothing when it is too late to start one.
fn time_left(until: Instant, now: Instant) -> Option<Duration> {
    until.checked_duration_since(now).filter(|rest| rest.as_millis() > 0)
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Take,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let &Datum::Int(limit) = fill::slot(values, plan.limit)? else {
        return Err(Fault::Form("a limit must be a whole number".into()));
    };
    let filter = fill::filter(&plan.filter, values, subs)?;
    let mut taken = Vec::new();
    if limit > 0 {
        // Stops before the limit of the statement, so that rows that are changed
        // already still reach the caller.
        let until = Instant::now() + link.limit / 4 * 3;
        let done = fill_up(link, plan, values, &filter, limit, until, &mut taken).await;
        if let Err(fault) = done {
            // Alone, the rows in `taken` are stored: an error would lose them.
            if link.session.is_some() || taken.is_empty() {
                return Err(fault);
            }
        }
    }
    Ok(MongoRows::documents(taken, Arc::clone(&plan.give)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_tried_once() {
        let filter = doc! { "state": "new" };
        assert_eq!(unseen(&filter, &[]), filter);
        let seen = [Bson::Int32(1)];
        let wanted = doc! { "$and": [{ "state": "new" }, { "_id": { "$nin": [1] } }] };
        assert_eq!(unseen(&filter, &seen), wanted);
    }

    #[test]
    fn the_change_of_a_candidate_checks_the_filter_again() {
        let filter = doc! { "state": "new" };
        let wanted = doc! { "$and": [{ "_id": 7 }, { "state": "new" }] };
        assert_eq!(picked(&Bson::Int32(7), &filter), wanted);
    }

    #[test]
    fn a_change_gets_only_the_time_that_is_left() {
        let now = Instant::now();
        assert_eq!(time_left(now + Duration::from_secs(2), now), Some(Duration::from_secs(2)));
        assert_eq!(time_left(now, now), None);
        assert_eq!(time_left(now, now + Duration::from_secs(1)), None);
    }

    #[test]
    fn candidates_keep_the_order_with_empty_values_last() {
        let flags = doc! { "vector2_empty0": 1 };
        let sort = doc! { "vector2_empty0": 1, "at": 1, "id": 1 };
        let pipeline = computed(doc! {}, &flags, &sort, 5);
        assert_eq!(pipeline[2], doc! { "$sort": sort });
        assert_eq!(pipeline[3], doc! { "$limit": 5_i64 });
    }
}
