//! `group`: the numbers for each group, as SQL gives them: a sum of no values is
//! empty, and a group of nothing without `by` is still one row.

use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::Slot;
use v2_db::plan::Sum;

use crate::cond::Cond;
use crate::fill;
use crate::io::Link;
use crate::order::empty_flag;
use crate::rows::MongoRows;
use crate::spec::{Coll, Key, OWN, key, one};

#[derive(Debug)]
pub(crate) struct Group {
    pub coll: Coll,
    pub filter: Cond,
    /// The stages after `$match`, made once.
    stages: Vec<Document>,
    pub limit: Slot,
    by: usize,
    /// For each sum: whether no rows give 0.
    counts: Vec<bool>,
    kinds: Arc<[Kind]>,
}

/// The value of a field in an aggregation. Old rows hold a decimal as text,
/// which `$sum` would skip and `$min` would order apart.
fn value_of(key: &Key) -> Bson {
    let field = format!("${}", key.name);
    if key.kind == Kind::Decimal {
        Bson::Document(doc! { "$toDecimal": field })
    } else {
        Bson::String(field)
    }
}

pub(crate) fn prepare(
    model: &Model,
    filter: Cond,
    by: &[FieldId],
    sums: &[(Sum, Option<FieldId>)],
    order: &[(u16, bool)],
    limit: Slot,
) -> Result<Group, String> {
    if by.is_empty() && sums.is_empty() {
        return Err("a group needs a field to group by or a number to add up".into());
    }
    let mut id = Document::new();
    let mut group = Document::new();
    // Turns what `$group` gathered into the number that SQL gives.
    let mut finish = Document::new();
    let mut kinds = Vec::with_capacity(by.len() + sums.len());
    for (index, field) in by.iter().enumerate() {
        let found = key(model, *field)?;
        if found.kind == Kind::Json {
            return Err(format!("{}.{} is stored as JSON, so MongoDB cannot group by it", model.name, found.name));
        }
        id.insert(format!("g{index}"), doc! { "$ifNull": [value_of(&found), null] });
        kinds.push(found.kind);
    }
    let mut counts = Vec::with_capacity(sums.len());
    for (index, (sum, field)) in sums.iter().enumerate() {
        let name = format!("a{index}");
        let found = field.map(|id| key(model, id)).transpose()?;
        counts.push(matches!(sum, Sum::Count | Sum::CountDistinct));
        // As `count(*)` of PostgreSQL: it counts rows, with a field named or not.
        if *sum == Sum::Count {
            group.insert(name, doc! { "$sum": 1 });
            kinds.push(Kind::Int);
            continue;
        }
        let Some(found) = found else {
            return Err(format!("{sum:?} needs a field to add up"));
        };
        let number = matches!(found.kind, Kind::Int | Kind::Float | Kind::Decimal);
        let allowed = match sum {
            Sum::Sum => number || found.kind == Kind::Duration,
            Sum::Average => number,
            Sum::Least | Sum::Most => found.kind != Kind::Json && found.kind != Kind::Bool,
            Sum::Count => true,
            Sum::CountDistinct => found.kind != Kind::Json,
        };
        if !allowed {
            return Err(format!("{}.{} has a kind that cannot be added up this way", model.name, found.name));
        }
        let value = value_of(&found);
        let field = format!("${}", found.name);
        kinds.push(match sum {
            Sum::Count | Sum::CountDistinct => Kind::Int,
            Sum::Average if found.kind == Kind::Int => Kind::Float,
            _ => found.kind,
        });
        match sum {
            Sum::Count => {} // Counted above.
            Sum::CountDistinct => {
                group.insert(name.clone(), doc! { "$addToSet": value });
                finish.insert(name.clone(), doc! { "$size": { "$setDifference": [format!("${name}"), [null]] } });
            }
            Sum::Sum => {
                let seen = format!("n{index}");
                group.insert(name.clone(), doc! { "$sum": value });
                group.insert(seen.clone(), doc! { "$sum": { "$cond": [{ "$gt": [field, null] }, 1, 0] } });
                finish.insert(
                    name.clone(),
                    doc! { "$cond": [{ "$gt": [format!("${seen}"), 0] }, format!("${name}"), null] },
                );
            }
            Sum::Average => {
                group.insert(name, doc! { "$avg": value });
            }
            Sum::Least => {
                group.insert(name, doc! { "$min": value });
            }
            Sum::Most => {
                group.insert(name, doc! { "$max": value });
            }
        }
    }
    group.insert("_id", if id.is_empty() { Bson::Null } else { Bson::Document(id) });
    let mut stages = vec![one("$group", group)];
    if !finish.is_empty() {
        stages.push(one("$addFields", finish));
    }
    stages.extend(ordering(order, by.len(), kinds.len())?);
    Ok(Group {
        coll: Coll::new(&model.table),
        filter,
        stages,
        limit,
        by: by.len(),
        counts,
        kinds: kinds.into(),
    })
}

/// The sort stages of a group. Any column may be empty, so each has its flag.
fn ordering(order: &[(u16, bool)], by: usize, columns: usize) -> Result<Vec<Document>, String> {
    let mut flags = Document::new();
    let mut sort = Document::new();
    for (place, down) in order {
        let place = usize::from(*place);
        if place >= columns {
            return Err(format!("group order names column {place}, but there are {columns} columns"));
        }
        let path = if place < by { format!("_id.g{place}") } else { format!("a{}", place - by) };
        let direction = if *down { -1 } else { 1 };
        let flag = format!("{OWN}empty{place}");
        flags.insert(flag.clone(), empty_flag(format!("${path}")));
        sort.insert(flag, direction);
        sort.insert(path, direction);
    }
    Ok(if sort.is_empty() {
        Vec::new()
    } else {
        vec![one("$addFields", flags), one("$sort", sort)]
    })
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Group,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let limit = match fill::slot(values, plan.limit)? {
        Datum::Int(number) if *number > 0 => *number,
        _ => return Err(Fault::Form("a limit must be a whole number above 0".into())),
    };
    let mut pipeline = Vec::with_capacity(plan.stages.len() + 2);
    pipeline.push(one("$match", fill::filter(&plan.filter, values, subs)?));
    pipeline.extend(plan.stages.iter().cloned());
    pipeline.push(one("$limit", limit));
    let found = link.aggregate(plan.coll.get(link.db), pipeline).await?;
    let damaged = || Fault::Form("a group is damaged".into());
    let mut rows = Vec::with_capacity(found.len());
    for document in &found {
        let mut row = Vec::with_capacity(plan.kinds.len());
        for (place, kind) in plan.kinds.iter().enumerate() {
            let raw = if place < plan.by {
                let id = document.get_document("_id").map_err(|_| damaged())?;
                id.get(format!("g{place}").as_str()).map_err(|_| damaged())?
            } else {
                document.get(format!("a{}", place - plan.by).as_str()).map_err(|_| damaged())?
            };
            row.push(crate::read_value::datum(*kind, "number of a group", raw)?);
        }
        rows.push(row);
    }
    if rows.is_empty() && plan.by == 0 {
        rows.push(plan.counts.iter().map(|count| if *count { Datum::Int(0) } else { Datum::Null }).collect());
    }
    Ok(MongoRows::values(rows, Arc::clone(&plan.kinds)))
}
