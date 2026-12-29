//! Reads as Cypher: rows, the lock of rows and counts. Every read sees what is
//! committed when the statement runs (read committed), so a count in the statement
//! after a lock sees what the lock waited for.

use v2_db::model::{FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Slot};
use v2_db::plan::Order;

use crate::value::encode::Enc;
use crate::cypher::filter::{comparable, condition};
use crate::cypher::matching::matching;
use crate::cypher::names::{LOCK, quote};
use crate::cypher::stmt::{Ctx, Stmt, compare_prop, field_at, key_prop};

/// The clause that takes the write lock of a node until the transaction ends: a
/// write of a property that is removed again.
#[must_use]
pub fn lock_of(var: &str) -> String {
    format!("SET {var}.{LOCK} = true REMOVE {var}.{LOCK}")
}

/// Rows with these fields, in the order of `order`, up to `limit`.
///
/// # Errors
/// A field cannot be returned or ordered.
pub fn select(
    cx: &mut Ctx<'_>,
    model: &Model,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    limit: Slot,
) -> Result<(String, Vec<Kind>), String> {
    let (items, kinds) = returned(model, "n", fields)?;
    let base = matching(cx, model, "n", None, filter)?;
    let order = order_by(model, order)?;
    let limit = cx.slot(limit, Enc::Value(Kind::Int));
    Ok((format!("{base} RETURN {items}{order} LIMIT {limit}"), kinds))
}

/// The first step of a locked read: the rows that the read would give (in its
/// order, else by key), then locked in the order of the key. It returns their ids.
///
/// # Errors
/// A field cannot be ordered.
pub fn select_lock(
    mut cx: Ctx<'_>,
    model: &Model,
    filter: &Filter,
    order: &[Order],
    limit: Slot,
) -> Result<Stmt, String> {
    let base = matching(&mut cx, model, "n", None, filter)?;
    let key = key_prop(model)?;
    let order = if order.is_empty() { format!(" ORDER BY n.{key} ASC") } else { order_by(model, order)? };
    let limit = cx.slot(limit, Enc::Value(Kind::Int));
    let text = format!(
        "{base} WITH n{order} LIMIT {limit} WITH n ORDER BY n.{key} ASC {} RETURN elementId(n) AS c0",
        lock_of("n")
    );
    Ok(cx.finish(text, vec![Kind::Text]))
}

/// The read after `select_lock`: the locked rows (`$ids`) that still match.
///
/// # Errors
/// A field cannot be returned or ordered.
pub fn locked_rows(
    mut cx: Ctx<'_>,
    model: &Model,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
) -> Result<Stmt, String> {
    let (items, kinds) = returned(model, "n", fields)?;
    let base = matching(&mut cx, model, "n", Some("elementId(n) IN $ids"), filter)?;
    let order = if order.is_empty() {
        format!(" ORDER BY n.{} ASC", key_prop(model)?)
    } else {
        order_by(model, order)?
    };
    Ok(cx.finish(format!("{base} RETURN {items}{order}"), kinds))
}

/// Locks every row of the filter in the order of the key. Gives only their number.
///
/// # Errors
/// The filter cannot be answered.
pub fn lock(mut cx: Ctx<'_>, model: &Model, filter: &Filter) -> Result<Stmt, String> {
    let base = matching(&mut cx, model, "n", None, filter)?;
    let text = format!(
        "{base} WITH n ORDER BY n.{} ASC {} RETURN count(*) AS c0",
        key_prop(model)?,
        lock_of("n")
    );
    Ok(cx.finish(text, vec![Kind::Int]))
}

/// The ids of the rows of `filter`, each locked, in the order of the key.
///
/// # Errors
/// The filter cannot be answered.
pub fn lock_ids(mut cx: Ctx<'_>, model: &Model, filter: &Filter) -> Result<Stmt, String> {
    let base = matching(&mut cx, model, "n", None, filter)?;
    let text = format!(
        "{base} WITH n ORDER BY n.{} ASC {} RETURN elementId(n) AS c0",
        key_prop(model)?,
        lock_of("n")
    );
    Ok(cx.finish(text, vec![Kind::Text]))
}

/// One number for each mark over the rows of `filter`. A mark is computed before
/// the count, so each row is judged once.
///
/// # Errors
/// A filter cannot be answered.
pub fn counts(
    cx: &mut Ctx<'_>,
    model_id: ModelId,
    filter: &Filter,
    marks: &[Filter],
) -> Result<(String, Vec<Kind>), String> {
    let model = cx.model(model_id)?;
    let base = matching(cx, model, "n", None, filter)?;
    if marks.is_empty() {
        return Ok((format!("{base} RETURN count(n) AS c0"), vec![Kind::Int]));
    }
    let mut lets = Vec::with_capacity(marks.len());
    for (i, mark) in marks.iter().enumerate() {
        lets.push(format!("({}) AS m{i}", condition(cx, model, "n", mark)?));
    }
    let counted: Vec<String> = (0..marks.len()).map(|i| format!("count(CASE WHEN m{i} THEN 1 END) AS c{i}")).collect();
    let text = format!("{base} WITH {} RETURN {}", lets.join(", "), counted.join(", "));
    Ok((text, vec![Kind::Int; marks.len()]))
}

/// The items of `RETURN` for fields of the node `var`, and their kinds. A
/// statement needs one column: with no field, a `1` is returned.
///
/// # Errors
/// A field is not in the model.
pub fn returned(model: &Model, var: &str, fields: &[FieldId]) -> Result<(String, Vec<Kind>), String> {
    if fields.is_empty() {
        return Ok(("1 AS c0".into(), vec![Kind::Int]));
    }
    let mut items = Vec::with_capacity(fields.len());
    let mut kinds = Vec::with_capacity(fields.len());
    for (i, id) in fields.iter().enumerate() {
        let fd = field_at(model, *id)?;
        items.push(format!("{var}.{} AS c{i}", quote(&fd.name)));
        kinds.push(fd.kind);
    }
    Ok((items.join(", "), kinds))
}

/// ` ORDER BY ...` for the orders of a read. Neo4j puts a null last going up and
/// first going down, which is the rule: an empty value is the largest.
///
/// # Errors
/// A field cannot be ordered.
pub fn order_by(model: &Model, order: &[Order]) -> Result<String, String> {
    if order.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::with_capacity(order.len());
    for item in order {
        let fd = comparable(model, item.field)?;
        parts.push(format!("n.{} {}", compare_prop(fd), if item.down { "DESC" } else { "ASC" }));
    }
    Ok(format!(" ORDER BY {}", parts.join(", ")))
}
