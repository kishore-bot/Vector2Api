//! Keyset pages: the rows after a cursor, in the order of `order`.
//!
//! The cursor is one value for each order field. The first page has all of
//! them empty. A page must end its order with a field that is never empty (the
//! key), so an empty last value can only mean "first page".

use v2_db::model::{Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Slot};
use v2_db::plan::Order;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::read::order_list;

pub(crate) fn page(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    after: &[Slot],
    limit: Slot,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    if order.is_empty() || order.len() != after.len() {
        return Err(format!(
            "a page needs one cursor value for each of its {} order fields, got {}",
            order.len(),
            after.len()
        ));
    }
    let last = field_of(model, order[order.len() - 1].field)?;
    if last.nullable {
        return Err(format!(
            "a page must end its order with a field that is never empty, such as the key; {} can be empty",
            last.name
        ));
    }
    let alias = cx.scope();
    let mut names = Vec::with_capacity(fields.len() + order.len());
    let mut columns = Vec::with_capacity(fields.len() + order.len());
    for id in fields {
        names.push(cx.column(&alias, &field_of(model, *id)?.name));
        columns.push(Column::Field(*id));
    }
    // The cursor reads these too, so the runner can make the next cursor.
    for item in order {
        names.push(cx.column(&alias, &field_of(model, item.field)?.name));
        columns.push(Column::Field(item.field));
    }
    let base = cx.filter(model, &alias, filter)?;
    let keys = cursor(cx, model, &alias, order, after)?;
    let last_cursor = &keys[keys.len() - 1];
    let guard = format!(
        "({} IS NULL OR ({}))",
        last_cursor.value,
        keyset(cx, &keys)
    );
    let sql = format!(
        "SELECT {} FROM {} WHERE ({base}) AND {guard}{} LIMIT {}",
        names.join(", "),
        cx.table(model, &alias),
        order_list(cx, model, &alias, order)?,
        cx.arg(limit, Kind::Int, false)?
    );
    Ok((sql, columns))
}

/// One order field with its cursor value and its column.
struct Key {
    column: String,
    value: String,
    down: bool,
}

fn cursor(
    cx: &mut Cx<'_>,
    model: &Model,
    alias: &str,
    order: &[Order],
    after: &[Slot],
) -> Result<Vec<Key>, String> {
    let mut keys = Vec::with_capacity(order.len());
    for (item, slot) in order.iter().zip(after) {
        let f: &Field = field_of(model, item.field)?;
        let value = cx.arg(*slot, f.kind, false)?;
        keys.push(Key {
            column: cx.d.comparable(&cx.compared(alias, f), f.kind),
            value: cx.d.comparable(&value, f.kind),
            down: item.down,
        });
    }
    Ok(keys)
}

/// Rows that come after the cursor: equal on every earlier field, and after it
/// on this one. The empty value is the largest, as in `order_list`.
fn keyset(cx: &Cx<'_>, keys: &[Key]) -> String {
    let mut branches = Vec::with_capacity(keys.len());
    for (i, key) in keys.iter().enumerate() {
        let mut parts: Vec<String> = keys[..i]
            .iter()
            .map(|earlier| cx.d.same(&earlier.column, &earlier.value))
            .collect();
        parts.push(after(key));
        branches.push(format!("({})", parts.join(" AND ")));
    }
    branches.join(" OR ")
}

/// One field is after the cursor value. Only the rows that are not equal count.
fn after(key: &Key) -> String {
    if key.down {
        // Smaller values come later. An empty cursor is the largest value.
        format!(
            "({} IS NOT NULL AND ({} IS NULL OR {} < {}))",
            key.column, key.value, key.column, key.value
        )
    } else {
        // Larger values come later, and an empty one is the largest of all.
        format!(
            "({} IS NOT NULL AND ({} IS NULL OR {} > {}))",
            key.value, key.column, key.column, key.value
        )
    }
}
