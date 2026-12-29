//! Keyset pages: the rows after a cursor, in the order of `order`. The first page
//! has every cursor value empty. The columns are the fields, then the order fields,
//! as PostgreSQL gives them, so the next cursor can be made.

use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::{Filter, Slot};
use v2_db::plan::Order;

use crate::value::encode::Enc;
use crate::cypher::filter::comparable;
use crate::cypher::names::quote;
use crate::cypher::matching::matching;
use crate::cypher::read::order_by;
use crate::cypher::stmt::{Ctx, compare_enc, compare_prop, field_at};

/// One order field with its column, its cursor value and its direction.
struct Key {
    column: String,
    value: String,
    down: bool,
}

/// # Errors
/// The order cannot be paged.
pub fn page(
    cx: &mut Ctx<'_>,
    model: &Model,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    after: &[Slot],
    limit: Slot,
) -> Result<(String, Vec<Kind>), String> {
    if order.is_empty() || order.len() != after.len() {
        return Err(format!(
            "a page needs one cursor value for each of its {} order fields, got {}",
            order.len(),
            after.len()
        ));
    }
    let last = field_at(model, order[order.len() - 1].field)?;
    if last.nullable {
        return Err(format!(
            "a page must end its order with a field that is never empty, such as the key; {} can be empty",
            last.name
        ));
    }
    let mut items = Vec::with_capacity(fields.len() + order.len());
    let mut kinds = Vec::with_capacity(fields.len() + order.len());
    for id in fields.iter().copied().chain(order.iter().map(|item| item.field)) {
        let fd = field_at(model, id)?;
        items.push(format!("n.{} AS c{}", quote(&fd.name), kinds.len()));
        kinds.push(fd.kind);
    }
    let base = matching(cx, model, "n", None, filter)?;
    let mut keys = Vec::with_capacity(order.len());
    for (item, slot) in order.iter().zip(after) {
        let fd = comparable(model, item.field)?;
        let enc: Enc = compare_enc(fd);
        keys.push(Key { column: format!("n.{}", compare_prop(fd)), value: cx.slot(*slot, enc), down: item.down });
    }
    let first = &keys[keys.len() - 1].value;
    let guard = format!("({first} IS NULL OR ({}))", keyset(&keys));
    let order = order_by(model, order)?;
    let limit = cx.slot(limit, Enc::Value(Kind::Int));
    // The filter is in the MATCH already; the guard must not bind to only a part of it.
    let text = format!("{base} WITH n WHERE {guard} RETURN {}{order} LIMIT {limit}", items.join(", "));
    Ok((text, kinds))
}

/// Rows after the cursor: equal on every earlier key, and after it on this one.
/// The same rules as PostgreSQL: an empty value is the largest.
fn keyset(keys: &[Key]) -> String {
    let mut branches = Vec::with_capacity(keys.len());
    for (i, key) in keys.iter().enumerate() {
        let mut parts: Vec<String> = keys[..i]
            .iter()
            .map(|k| format!("({0} = {1} OR ({1} IS NULL AND {0} IS NULL))", k.column, k.value))
            .collect();
        let (column, value) = (&key.column, &key.value);
        parts.push(if key.down {
            format!("({column} IS NOT NULL AND ({value} IS NULL OR {column} < {value}))")
        } else {
            format!("({value} IS NOT NULL AND ({column} IS NULL OR {column} > {value}))")
        });
        branches.push(format!("({})", parts.join(" AND ")));
    }
    branches.join(" OR ")
}
