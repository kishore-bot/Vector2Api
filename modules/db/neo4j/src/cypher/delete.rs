//! `Delete`: lock the rows, walk the rows that refer to them level by level
//! (restrict, cascade, set_null as PostgreSQL does), then remove the nodes. The
//! walk texts are the same for every model; only the root rows come from the plan.

use v2_db::model::{Catalog, Kind, Model, OnDelete};
use v2_db::op::Filter;

use crate::cypher::names::quote;
use crate::cypher::matching::matching;
use crate::cypher::read::lock_ids;
use crate::cypher::stmt::{Ctx, Stmt};

/// What the walk needs to know of one label.
#[derive(Debug)]
pub struct Label {
    pub table: Box<str>,
    pub tenant: Option<Box<str>>,
    /// The fields that are links, each with what the model says now about a delete of
    /// its target. The word on a relationship is of the day when it was made.
    pub refs: Vec<(Box<str>, OnDelete)>,
}

#[derive(Debug)]
pub struct Delete {
    /// The ids (`c0`) of the root rows, locked.
    pub lock: Stmt,
    /// After the lock: the ids (`$ids`) that still match.
    pub recheck: Stmt,
    /// Every model of the catalog. A label that is not here is refused.
    pub labels: Vec<Label>,
}

/// # Errors
/// The filter cannot be answered.
pub fn delete(catalog: &Catalog, model: &Model, filter: &Filter) -> Result<Delete, String> {
    let lock = lock_ids(Ctx::new(catalog), model, filter)?;
    let mut cx = Ctx::new(catalog);
    let base = matching(&mut cx, model, "n", Some("elementId(n) IN $ids"), filter)?;
    let recheck = cx.finish(format!("{base} RETURN elementId(n) AS c0"), vec![Kind::Text]);
    let labels = catalog
        .models
        .iter()
        .map(|model| Label {
            table: model.table.clone(),
            tenant: model
                .tenant
                .and_then(|id| model.fields.get(usize::from(id.0)))
                .map(|field| field.name.clone()),
            refs: model
                .fields
                .iter()
                .filter_map(|field| Some((field.name.clone(), field.refers.as_ref()?.on_delete)))
                .collect(),
        })
        .collect();
    Ok(Delete { lock, recheck, labels })
}

/// Empties one link of the rows `$ids` of `label`. The relationship is removed
/// with the node that it pointed to.
#[must_use]
pub fn empty_link(label: &str, field: &str) -> String {
    format!(
        "MATCH (c:{}) WHERE elementId(c) IN $ids SET c.{} = null",
        quote(label),
        quote(field)
    )
}
