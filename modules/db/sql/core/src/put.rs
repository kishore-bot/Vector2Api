//! PostgreSQL `put`: `INSERT ... ON CONFLICT (rule) DO UPDATE`, one statement, so
//! two workers cannot both add. A conflict on another unique rule than the named
//! one is an error of the database.
//!
//! "Was it new": `xmax` of the returned row is 0 for a row that this statement
//! inserted, and the number of this transaction for a row that it updated.

use v2_db::model::{FieldId, Kind, ModelId};
use v2_db::op::{Filter, Owned, Put};

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::write::{owned_value, owner_exists, put_value};

/// The answer is `give` and the "new" bool. With `owned` the first two columns are
/// the owner check and the changed mark, as in an update, and there is always one row.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    values: &[(FieldId, Put)],
    conflict: &[FieldId],
    guard: &Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() || conflict.is_empty() {
        return Err("a put needs its values and the unique rule that picks the row".into());
    }
    let alias = cx.scope();
    let mut names = Vec::with_capacity(values.len());
    let mut exprs = Vec::with_capacity(values.len());
    for (id, put) in values {
        let f = field_of(model, *id)?;
        names.push(cx.d.quote(&f.name));
        exprs.push(put_value(cx, model, None, put, f.kind)?);
    }
    let target = conflict
        .iter()
        .map(|id| field_of(model, *id).map(|f| cx.d.quote(&f.name)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut assigns = Vec::with_capacity(set.len().max(1));
    for (id, put) in set {
        let f = field_of(model, *id)?;
        let value = put_value(cx, model, Some(&alias), put, f.kind)?;
        assigns.push(format!("{} = {value}", cx.d.quote(&f.name)));
    }
    if assigns.is_empty() {
        // `DO NOTHING` gives no row back, and a second read could miss a row that
        // another worker has just committed. So a column takes its own value.
        let first = field_of(model, conflict[0])?;
        assigns.push(format!("{} = {}", cx.d.quote(&first.name), cx.column(&alias, &first.name)));
    }
    let cond = cx.filter(model, &alias, guard)?;
    let mut checks = Vec::with_capacity(owned.len());
    for check in owned {
        let key = owned_value(values, &exprs, check)?;
        checks.push(owner_exists(cx, check, &key, field_of(model, check.field)?.nullable)?);
    }
    let mut back = Vec::with_capacity(give.len() + 2);
    let mut columns = Vec::with_capacity(give.len() + 3);
    for id in give {
        back.push(cx.column(&alias, &field_of(model, *id)?.name));
        columns.push(Column::Field(*id));
    }
    back.push(format!("({}.xmax = 0)", cx.d.quote(&alias)));
    columns.push(Column::Number(Kind::Bool));
    let into = format!("INSERT INTO {} ({})", cx.table(model, &alias), names.join(", "));
    let tail = format!(
        "ON CONFLICT ({}) DO UPDATE SET {} WHERE {cond}",
        target.join(", "),
        assigns.join(", ")
    );
    if checks.is_empty() {
        let sql = format!("{into} SELECT {} {tail} RETURNING {}", exprs.join(", "), back.join(", "));
        return Ok((sql, columns));
    }
    // The owner check is its own row, so a missing owner is told apart from a row
    // that `guard` refuses.
    let (own, ch) = (cx.d.quote(&cx.scope()), cx.d.quote(&cx.scope()));
    let mut inner = vec!["1 AS \"c0\"".to_owned()];
    let mut outer = vec![format!("{own}.\"ok\"")];
    for (i, value) in back.iter().enumerate() {
        inner.push(format!("{value} AS \"c{}\"", i + 1));
    }
    for i in 0..inner.len() {
        outer.push(format!("{ch}.\"c{i}\""));
    }
    let sql = format!(
        "WITH {own} AS MATERIALIZED (SELECT {} AS \"ok\"), \
         {ch} AS ({into} SELECT {} FROM {own} WHERE {own}.\"ok\" {tail} RETURNING {}) \
         SELECT {} FROM {own} LEFT JOIN {ch} ON TRUE",
        checks.join(" AND "),
        exprs.join(", "),
        inner.join(", "),
        outer.join(", "),
    );
    let mut all = vec![Column::Owner, Column::Changed];
    all.append(&mut columns);
    Ok((sql, all))
}
