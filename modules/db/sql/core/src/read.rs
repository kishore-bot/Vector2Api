//! Reads: rows, locks, counts and groups. A read that locks has no limit
//! for the lock: `lock` covers every row of its filter.

use v2_db::model::{FieldId, Kind, ModelId};
use v2_db::op::{Filter, Slot};
use v2_db::plan::{Order, Sum};

use crate::compiled::Column;
use crate::cx::{Cx, field_of};

/// Rows with the fields, in the order of `order`, up to `limit`. With `lock`
/// the rows are locked in the order of the key, and `order` is not used.
pub(crate) fn select(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    limit: Slot,
    lock: bool,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    let mut columns = Vec::with_capacity(fields.len());
    let mut names = Vec::with_capacity(fields.len());
    for id in fields {
        let f = field_of(model, *id)?;
        names.push(cx.column(&alias, &f.name));
        columns.push(Column::Field(*id));
    }
    // A statement needs at least one column. A driver ignores a `1`.
    let list = if names.is_empty() { "1".to_owned() } else { names.join(", ") };
    let cond = cx.filter(model, &alias, filter)?;
    let mut sql = format!(
        "SELECT {list} FROM {} WHERE {cond}",
        cx.table(model, &alias)
    );
    if lock {
        // The key order is the order of the locks, so no other order is kept.
        let key = field_of(model, model.key)?;
        sql.push_str(&format!(" ORDER BY {} ASC", cx.column(&alias, &key.name)));
    } else {
        sql.push_str(&order_list(cx, model, &alias, order)?);
    }
    sql.push_str(&format!(" LIMIT {}", cx.arg(limit, v2_db::model::Kind::Int, false)?));
    if lock {
        sql.push_str(&cx.d.lock(&alias, false));
    }
    Ok((sql, columns))
}

/// Locks every row of the filter, in the order of the key. No limit, so none is missed.
pub(crate) fn lock(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    let cond = cx.filter(model, &alias, filter)?;
    let key = field_of(model, model.key)?;
    let sql = format!(
        "SELECT 1 FROM {} WHERE {cond} ORDER BY {} ASC{}",
        cx.table(model, &alias),
        cx.column(&alias, &key.name),
        cx.d.lock(&alias, false)
    );
    Ok((sql, Vec::new()))
}

/// One number for each mark: the rows of `filter` that also match the mark.
/// Every mark counts the same rows, in one statement.
pub(crate) fn counts(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
    marks: &[Filter],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    let base = cx.filter(model, &alias, filter)?;
    let mut parts = Vec::with_capacity(marks.len().max(1));
    if marks.is_empty() {
        parts.push("count(*)".to_owned());
    }
    for mark in marks {
        let cond = cx.filter(model, &alias, mark)?;
        parts.push(cx.d.count_when(&cond));
    }
    let columns = vec![Column::Number; parts.len()];
    let sql = format!(
        "SELECT {} FROM {} WHERE {base}",
        parts.join(", "),
        cx.table(model, &alias)
    );
    Ok((sql, columns))
}

/// Groups by `by`, with one aggregate for each entry of `sums`, in that order.
/// `order` names an output column by its place: first `by`, then `sums`.
pub(crate) fn group(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
    by: &[FieldId],
    sums: &[(Sum, Option<FieldId>)],
    order: &[(u16, bool)],
    limit: Slot,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    if by.is_empty() && sums.is_empty() {
        return Err("a group needs a field to group by or a number to add up".into());
    }
    let mut parts = Vec::with_capacity(by.len() + sums.len());
    let mut columns = Vec::with_capacity(by.len() + sums.len());
    let mut group_by = Vec::with_capacity(by.len());
    for id in by {
        let f = field_of(model, *id)?;
        let column = cx.column(&alias, &f.name);
        parts.push(column.clone());
        group_by.push(column);
        columns.push(Column::Field(*id));
    }
    for (sum, field) in sums {
        let aggregate = match (sum, field) {
            (Sum::Count, _) => "count(*)".to_owned(),
            (other, None) => return Err(format!("{other:?} needs a field to add up")),
            (Sum::CountDistinct, Some(id)) => {
                format!("count(DISTINCT {})", cx.column(&alias, &field_of(model, *id)?.name))
            }
            // The kinds of the results: a sum of Int is a bigint (the server gives numeric),
            // an average of Int or Float is a double, and a Decimal stays exact (numeric).
            (Sum::Sum, Some(id)) => {
                let f = field_of(model, *id)?;
                let column = cx.column(&alias, &f.name);
                match f.kind {
                    Kind::Int => format!("CAST(sum({column}) AS bigint)"),
                    _ => format!("sum({column})"),
                }
            }
            (Sum::Average, Some(id)) => {
                let f = field_of(model, *id)?;
                let column = cx.column(&alias, &f.name);
                match f.kind {
                    Kind::Int | Kind::Float => format!("CAST(avg({column}) AS double precision)"),
                    _ => format!("avg({column})"),
                }
            }
            (Sum::Least, Some(id)) => format!("min({})", cx.column(&alias, &field_of(model, *id)?.name)),
            (Sum::Most, Some(id)) => format!("max({})", cx.column(&alias, &field_of(model, *id)?.name)),
        };
        parts.push(aggregate);
        columns.push(Column::Number);
    }
    let cond = cx.filter(model, &alias, filter)?;
    let mut sql = format!(
        "SELECT {} FROM {} WHERE {cond}",
        parts.join(", "),
        cx.table(model, &alias)
    );
    if !group_by.is_empty() {
        sql.push_str(&format!(" GROUP BY {}", group_by.join(", ")));
    }
    let mut ordering = Vec::with_capacity(order.len());
    for (place, down) in order {
        if usize::from(*place) >= parts.len() {
            return Err(format!("group order names column {place}, but there are {} columns", parts.len()));
        }
        // Output columns are numbered from 1 in SQL.
        ordering.push(format!("{} {}", u32::from(*place) + 1, if *down { "DESC" } else { "ASC" }));
    }
    if !ordering.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", ordering.join(", ")));
    }
    sql.push_str(&format!(" LIMIT {}", cx.arg(limit, v2_db::model::Kind::Int, false)?));
    Ok((sql, columns))
}

/// ` ORDER BY ...` for a list of orders, or nothing. An empty value is the
/// largest: last when it goes up, first when it goes down. Page relies on this.
pub(crate) fn order_list(
    cx: &Cx<'_>,
    model: &v2_db::model::Model,
    alias: &str,
    order: &[Order],
) -> Result<String, String> {
    if order.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::with_capacity(order.len());
    for item in order {
        let f = field_of(model, item.field)?;
        let column = cx.column(alias, &f.name);
        parts.push(if item.down {
            format!("{column} DESC NULLS FIRST")
        } else {
            format!("{column} ASC NULLS LAST")
        });
    }
    Ok(format!(" ORDER BY {}", parts.join(", ")))
}
