//! Select, page, lock and count: prepared at startup, run with the values.

use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_db::op::Slot;
use v2_db::plan::Order;

use crate::cond::{Cond, Sub};
use crate::fill;
use crate::io::{Ask, Link};
use crate::order::{self, After, Sorting};
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, LOCK, MAX_KEYS, one};

/// A read of rows: a `select`, or a page with its cursor in `after`.
#[derive(Debug)]
pub(crate) struct Select {
    pub coll: Coll,
    pub filter: Cond,
    pub columns: Columns,
    pub projection: Document,
    pub sorting: Sorting,
    pub after: Vec<After>,
    pub limit: Slot,
    pub lock: bool,
}

#[derive(Debug)]
pub(crate) struct Counts {
    pub coll: Coll,
    pub base: Cond,
    pub marks: Vec<Cond>,
}

/// The values of every subquery, in their order: a later one may use an earlier one.
pub(crate) async fn subqueries(
    link: &mut Link<'_>,
    subs: &[Sub],
    values: &[Datum],
) -> Result<Vec<Vec<Bson>>, Fault> {
    let mut found: Vec<Vec<Bson>> = Vec::with_capacity(subs.len());
    for sub in subs {
        let filter = fill::filter(&sub.filter, values, &found)?;
        let name = &*sub.take.name;
        let ask = Ask {
            projection: crate::spec::projection([name]),
            limit: Some(MAX_KEYS as i64 + 1),
            ..Ask::default()
        };
        let documents = link.find(sub.coll.get(link.db), filter, ask).await?;
        if documents.len() > MAX_KEYS {
            return Err(Fault::Form(format!("a subquery gave more than {MAX_KEYS} rows")));
        }
        let mut list = Vec::with_capacity(documents.len());
        for document in &documents {
            // Stored values go back as they are; a missing field is empty.
            let value = document
                .get(name)
                .map_err(|_| Fault::Form("a stored row is damaged".into()))?;
            list.push(match value {
                Some(raw) => Bson::try_from(raw).map_err(|_| Fault::Form("a stored value is damaged".into()))?,
                None => Bson::Null,
            });
        }
        found.push(list);
    }
    Ok(found)
}

/// Holds the rows until the commit: the write makes every other transaction that
/// wants them fail with a conflict and start again with a new snapshot.
pub(crate) async fn lock(link: &mut Link<'_>, coll: &Coll, filter: Document) -> Result<u64, Fault> {
    link.update(coll.get(link.db), filter, doc! { "$inc": { LOCK: 1 } }).await
}

fn limit(values: &[Datum], at: Slot) -> Result<i64, Fault> {
    match fill::slot(values, at)? {
        Datum::Int(number) => Ok(*number),
        _ => Err(Fault::Form("a limit must be a whole number".into())),
    }
}

pub(crate) async fn select(
    link: &mut Link<'_>,
    plan: &Select,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let mut filter = fill::filter(&plan.filter, values, subs)?;
    if let Some(after) = order::after(&plan.after, values)? {
        filter = doc! { "$and": [filter, after] };
    }
    if plan.lock {
        lock(link, &plan.coll, filter.clone()).await?;
    }
    let limit = limit(values, plan.limit)?;
    // MongoDB reads a limit of 0 as "no limit".
    if limit <= 0 {
        return Ok(MongoRows::documents(Vec::new(), Arc::clone(&plan.columns)));
    }
    let coll = plan.coll.get(link.db);
    let documents = match &plan.sorting {
        Sorting::Plain(sort) => {
            let ask = Ask { projection: plan.projection.clone(), sort: sort.clone(), limit: Some(limit) };
            link.find(coll, filter, ask).await?
        }
        Sorting::Computed { flags, sort } => {
            let pipeline = vec![
                one("$match", filter),
                one("$addFields", flags.clone()),
                one("$sort", sort.clone()),
                one("$limit", limit),
                one("$project", plan.projection.clone()),
            ];
            link.aggregate(coll, pipeline).await?
        }
    };
    Ok(MongoRows::documents(documents, Arc::clone(&plan.columns)))
}

/// The one number that `$count` gives; no document means none.
fn counted(found: Option<&mongodb::bson::raw::RawDocument>) -> Result<i64, Fault> {
    let Some(document) = found else { return Ok(0) };
    let raw = document.get("n").map_err(|_| Fault::Form("a count is damaged".into()))?;
    match crate::read_value::datum(Kind::Int, "count", raw)? {
        Datum::Int(number) => Ok(number),
        _ => Err(Fault::Form("a count is damaged".into())),
    }
}

/// One `$match` and `$count` for one number; `$facet` for several, so that every
/// condition is the same query language as a find.
pub(crate) async fn counts(
    link: &mut Link<'_>,
    plan: &Counts,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let base = fill::filter(&plan.base, values, subs)?;
    let kinds: Arc<[Kind]> = vec![Kind::Int; plan.marks.len()].into();
    let coll = plan.coll.get(link.db);
    let damaged = |_| Fault::Form("a count is damaged".into());
    let mut row = Vec::with_capacity(plan.marks.len());
    if let [mark] = plan.marks.as_slice() {
        let mark = fill::filter(mark, values, subs)?;
        let both = if mark.is_empty() { base } else { doc! { "$and": [base, mark] } };
        let found = link.aggregate(coll, vec![one("$match", both), doc! { "$count": "n" }]).await?;
        row.push(Datum::Int(counted(found.first().map(|d| &**d))?));
    } else {
        let mut facets = Document::new();
        for (index, mark) in plan.marks.iter().enumerate() {
            let mark = fill::filter(mark, values, subs)?;
            facets.insert(
                format!("m{index}"),
                vec![Bson::Document(one("$match", mark)), Bson::Document(doc! { "$count": "n" })],
            );
        }
        let pipeline = vec![one("$match", base), one("$facet", facets)];
        let found = link.aggregate(coll, pipeline).await?;
        let answer = found.first().ok_or_else(|| Fault::Form("a count gave no answer".into()))?;
        for index in 0..plan.marks.len() {
            let list = answer.get_array(format!("m{index}").as_str()).map_err(damaged)?;
            let first = match list.into_iter().next() {
                Some(item) => item.map_err(damaged)?.as_document(),
                None => None,
            };
            row.push(Datum::Int(counted(first)?));
        }
    }
    Ok(MongoRows::values(vec![row], kinds))
}

/// The order of a select: the parts of an `Op` as keys of the model.
pub(crate) fn sorting(model: &v2_db::model::Model, order: &[Order]) -> Result<Sorting, String> {
    let mut keys = Vec::with_capacity(order.len());
    for item in order {
        let key = crate::spec::key(model, item.field)?;
        if key.kind == Kind::Json {
            return Err(format!("{}.{} is stored as JSON, so MongoDB cannot order by it", model.name, key.name));
        }
        keys.push((key, item.down));
    }
    Ok(order::sorting(&keys))
}
