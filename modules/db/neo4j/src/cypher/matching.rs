//! How a statement finds its rows: by the label, or from the full-text index when
//! the filter needs a search. A search started from the index runs once; inside a
//! condition it may run again for every row.

use v2_db::model::{FieldId, Kind, Model};
use v2_db::names::constraint;
use v2_db::op::{Filter, Slot};

use crate::value::encode::Enc;
use crate::cypher::filter::condition;
use crate::cypher::names::quote;
use crate::cypher::stmt::{Ctx, field_at};

/// The clauses that bind the node `var` to the rows of `filter`, ending in their
/// `WHERE`. `only` is one more condition that narrows the rows, such as their ids.
/// Every part of `filter` is kept, the tenant's with it.
///
/// # Errors
/// The filter cannot be answered.
pub fn matching(
    cx: &mut Ctx<'_>,
    model: &Model,
    var: &str,
    only: Option<&str>,
    filter: &Filter,
) -> Result<String, String> {
    let label = quote(&model.table);
    let narrow = only.map(|only| format!("{only} AND ")).unwrap_or_default();
    let Some((field, slot, rest)) = first_search(filter) else {
        let cond = condition(cx, model, var, filter)?;
        let cond = if only.is_some() { format!("({cond})") } else { cond };
        return Ok(format!("MATCH ({var}:{label}) WHERE {narrow}{cond}"));
    };
    let call = search_call(cx, model, field, slot)?;
    let cond = condition(cx, model, var, &rest)?;
    Ok(format!("{call} YIELD node AS {var} WITH {var} WHERE {var}:{label} AND {narrow}({cond})"))
}

/// The call of the index of a searchable field.
///
/// # Errors
/// The field is not a searchable text.
pub fn search_call(cx: &mut Ctx<'_>, model: &Model, field: FieldId, slot: Slot) -> Result<String, String> {
    let fd = field_at(model, field)?;
    if fd.kind != Kind::Text || !fd.searchable {
        return Err(format!("search needs a Searchable() text field, and {} is not one", fd.name));
    }
    let query = cx.slot(slot, Enc::Query);
    // The index name is made of checked names, so it can stand in the text.
    let index = constraint(&model.table, &[fd.name.as_ref()], "search");
    Ok(format!("CALL db.index.fulltext.queryNodes('{index}', {query})"))
}

/// The first search that every row must pass (the filter itself, or a part of an
/// `All`), and the filter without it. A search under `Any` or `Not` is not one.
fn first_search(filter: &Filter) -> Option<(FieldId, Slot, Filter)> {
    match filter {
        Filter::Search { field, slot } => Some((*field, *slot, Filter::All(Vec::new()))),
        Filter::All(list) => list.iter().enumerate().find_map(|(at, item)| {
            let (field, slot, rest) = first_search(item)?;
            let mut others = list.clone();
            others.remove(at);
            if rest != Filter::All(Vec::new()) {
                others.insert(at, rest);
            }
            Some((field, slot, Filter::All(others)))
        }),
        _ => None,
    }
}
