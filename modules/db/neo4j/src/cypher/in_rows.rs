//! `field IN (SELECT take FROM other WHERE ...)` as an existence test: it asks the
//! index of the taken property for one value, and never collects the other table.

use v2_db::model::{FieldId, Model, ModelId};
use v2_db::op::Filter;

use crate::cypher::filter::{comparable, condition};
use crate::cypher::names::quote;
use crate::cypher::stmt::{Ctx, compare_prop};

/// The test on the node `var`. Under a `NOT` (`negated`) the answer must be
/// unknown where SQL's is, so it is spelled out. Elsewhere unknown and false
/// drop the same rows, and the plain form lets the planner work.
///
/// # Errors
/// A field cannot be compared, or the inner filter cannot be answered.
pub fn in_rows(
    cx: &mut Ctx<'_>,
    model: &Model,
    var: &str,
    (field, other, take): (FieldId, ModelId, FieldId),
    filter: &Filter,
    negated: bool,
) -> Result<String, String> {
    let fd = comparable(model, field)?;
    let target = cx.model(other)?;
    let taken = comparable(target, take)?;
    if taken.kind != fd.kind {
        return Err(format!("{} and {} must have the same kind to be compared", fd.name, taken.name));
    }
    let sub = cx.var();
    // Inside its own WHERE only true counts, whatever stands around the test.
    let inner = condition(cx, target, &sub, filter)?;
    let rows = format!("EXISTS {{ MATCH ({sub}:{}) WHERE", quote(&target.table));
    let column = format!("{var}.{}", compare_prop(fd));
    let value = format!("{sub}.{}", compare_prop(taken));
    let found = format!("{rows} {value} = {column} AND ({inner}) }}");
    if !negated {
        return Ok(found);
    }
    // SQL: an empty value is unknown when the set has any row, and false for an empty set.
    // The empty values of the set are left out, as for every database: one of
    // them must not take every row away (see `Filter::Not`).
    let filled = if taken.nullable { format!("{value} IS NOT NULL AND ") } else { String::new() };
    Ok(format!(
        "CASE WHEN {found} THEN true WHEN {column} IS NULL AND {rows} {filled}({inner}) }} THEN null ELSE false END"
    ))
}
