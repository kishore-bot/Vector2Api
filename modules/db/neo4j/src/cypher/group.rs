//! Groups: one row for each value of the `by` fields, with the numbers of `sums`.
//! The columns are the `by` fields, then the sums.

use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::{Filter, Slot};
use v2_db::plan::Sum;

use crate::value::encode::Enc;
use crate::cypher::filter::comparable;
use crate::cypher::names::{quote, sort_of};
use crate::cypher::matching::matching;
use crate::cypher::stmt::{Ctx, compare_prop, field_at};

/// `order` names an output column by its place.
///
/// # Errors
/// A sum cannot be made exactly on Neo4j.
pub fn group(
    cx: &mut Ctx<'_>,
    model: &Model,
    filter: &Filter,
    by: &[FieldId],
    sums: &[(Sum, Option<FieldId>)],
    order: &[(u16, bool)],
    limit: Slot,
) -> Result<(String, Vec<Kind>), String> {
    if by.is_empty() && sums.is_empty() {
        return Err("a group needs a field to group by or a number to add up".into());
    }
    let mut items = Vec::with_capacity(by.len() + sums.len());
    let mut kinds = Vec::with_capacity(by.len() + sums.len());
    // The name that orders each output column. A decimal is stored as text, so it
    // is grouped and ordered by its sort key, which is a column of its own.
    let mut order_names = Vec::with_capacity(by.len() + sums.len());
    for (i, id) in by.iter().enumerate() {
        let fd = comparable(model, *id)?;
        if fd.kind == Kind::Decimal {
            items.push(format!("n.{} AS k{i}", quote(&sort_of(&fd.name))));
            items.push(format!("head(collect(n.{})) AS c{i}", quote(&fd.name)));
            order_names.push(format!("k{i}"));
        } else {
            items.push(format!("n.{} AS c{i}", quote(&fd.name)));
            order_names.push(format!("c{i}"));
        }
        kinds.push(fd.kind);
    }
    for (j, (sum, field)) in sums.iter().enumerate() {
        let place = by.len() + j;
        let column = format!("c{place}");
        let (expr, kind) = aggregate(model, *sum, *field)?;
        items.push(format!("{expr} AS {column}"));
        kinds.push(kind);
        match (sum, kind) {
            (Sum::Least | Sum::Most, Kind::Decimal) => {
                // The pair again, for its first part: the sort key of the answer.
                let function = if *sum == Sum::Least { "min" } else { "max" };
                let fd = field_at(model, field.ok_or("a smallest value needs a field")?)?;
                items.push(format!("{function}(n.{}) AS k{place}", quote(&sort_of(&fd.name))));
                order_names.push(format!("k{place}"));
            }
            _ => order_names.push(column),
        }
    }
    let base = matching(cx, model, "n", None, filter)?;
    let mut text = format!("{base} RETURN {}", items.join(", "));
    let mut ordering = Vec::with_capacity(order.len());
    for (place, down) in order {
        let name = order_names.get(usize::from(*place)).ok_or_else(|| {
            format!("group order names column {place}, but there are {}", order_names.len())
        })?;
        ordering.push(format!("{name} {}", if *down { "DESC" } else { "ASC" }));
    }
    if !ordering.is_empty() {
        text.push_str(&format!(" ORDER BY {}", ordering.join(", ")));
    }
    let limit = cx.slot(limit, Enc::Value(Kind::Int));
    text.push_str(&format!(" LIMIT {limit}"));
    Ok((text, kinds))
}

/// One aggregate and the kind of its result. An empty sum is null, as in SQL.
fn aggregate(model: &Model, sum: Sum, field: Option<FieldId>) -> Result<(String, Kind), String> {
    let Some(id) = field else {
        return match sum {
            Sum::Count => Ok(("count(*)".into(), Kind::Int)),
            other => Err(format!("{other:?} needs a field to add up")),
        };
    };
    if sum == Sum::Count {
        // As PostgreSQL: a count with a field still counts the rows.
        return Ok(("count(*)".into(), Kind::Int));
    }
    let fd = comparable(model, id)?;
    let prop = format!("n.{}", quote(&fd.name));
    Ok(match (sum, fd.kind) {
        (Sum::CountDistinct, _) => (format!("count(DISTINCT n.{})", compare_prop(fd)), Kind::Int),
        (Sum::Sum, Kind::Int | Kind::Float | Kind::Duration) => {
            (format!("CASE WHEN count({prop}) = 0 THEN null ELSE sum({prop}) END"), fd.kind)
        }
        (Sum::Average, Kind::Int | Kind::Float) => (format!("avg({prop})"), Kind::Float),
        (Sum::Sum | Sum::Average, Kind::Decimal) => {
            return Err(format!(
                "{} is a decimal: Neo4j cannot add decimals exactly. Sum it in code, or use a PostgreSQL database",
                fd.name
            ));
        }
        (Sum::Sum | Sum::Average, _) => return Err(format!("{} is not a number, so it cannot be added up", fd.name)),
        (Sum::Least | Sum::Most, Kind::Decimal) => {
            // The sort key decides; the text comes with it.
            let function = if sum == Sum::Least { "min" } else { "max" };
            let pair = format!("CASE WHEN {prop} IS NULL THEN null ELSE [n.{}, {prop}] END", compare_prop(fd));
            (format!("{function}({pair})[1]"), Kind::Decimal)
        }
        (Sum::Least, _) => (format!("min({prop})"), fd.kind),
        (Sum::Most, _) => (format!("max({prop})"), fd.kind),
        (Sum::Count, _) => ("count(*)".into(), Kind::Int),
    })
}
