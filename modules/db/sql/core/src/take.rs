//! PostgreSQL `take`, in one statement: a first part picks free rows and locks
//! them (`SKIP LOCKED`: a row that another worker holds is left out), a second
//! changes them, and the answer comes in the order of the values from before the
//! change. The first part is `MATERIALIZED`, so it runs once and its limit holds.

use v2_db::model::{FieldId, ModelId};
use v2_db::op::{Filter, Put, Slot};
use v2_db::plan::Order;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::read::order_list;
use crate::write::put_value;

/// The order of a take: as asked, then by the key, so that it is always the same.
pub(crate) fn with_key(order: &[Order], key: FieldId) -> Vec<Order> {
    let mut full = order.to_vec();
    if !full.iter().any(|item| item.field == key) {
        full.push(Order { field: key, down: false });
    }
    full
}

pub(crate) fn take(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    limit: Slot,
    set: &[(FieldId, Put)],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    if set.is_empty() {
        return Err("say what to change: a take needs at least one field".into());
    }
    let key = field_of(model, model.key)?;
    let full = with_key(order, model.key);
    let (pick, row, done, changed) = (cx.scope(), cx.scope(), cx.scope(), cx.scope());
    let cond = cx.filter(model, &row, filter)?;
    let mut picked = vec![format!("{} AS \"k\"", cx.column(&row, &key.name))];
    for (i, item) in full.iter().enumerate() {
        let f = field_of(model, item.field)?;
        picked.push(format!("{} AS \"o{i}\"", cx.column(&row, &f.name)));
    }
    let ordered = order_list(cx, model, &row, &full)?;
    let limit = cx.arg(limit, v2_db::model::Kind::Int, false)?;
    let pick_sql = format!(
        "SELECT {} FROM {} WHERE {cond}{ordered} LIMIT {limit}{}",
        picked.join(", "),
        cx.table(model, &row),
        cx.d.skip_locked(&row)
    );
    let mut assigns = Vec::with_capacity(set.len());
    for (id, put) in set {
        let f = field_of(model, *id)?;
        let value = put_value(cx, model, Some(&done), put, f.kind)?;
        assigns.push(format!("{} = {value}", cx.d.quote(&f.name)));
    }
    let mut back = Vec::with_capacity(fields.len() + full.len());
    let mut names = Vec::with_capacity(fields.len());
    let mut columns = Vec::with_capacity(fields.len());
    for (i, id) in fields.iter().enumerate() {
        let f = field_of(model, *id)?;
        back.push(format!("{} AS \"c{i}\"", cx.column(&done, &f.name)));
        names.push(cx.column(&changed, &format!("c{i}")));
        columns.push(Column::Field(*id));
    }
    let mut sorted = Vec::with_capacity(full.len());
    for (i, item) in full.iter().enumerate() {
        back.push(format!("{} AS \"o{i}\"", cx.column(&pick, &format!("o{i}"))));
        sorted.push(cx.d.order(&cx.column(&changed, &format!("o{i}")), item.down));
    }
    // A statement needs at least one column. A driver ignores a `1`.
    let list = if names.is_empty() { "1".to_owned() } else { names.join(", ") };
    let sql = format!(
        "WITH {pick} AS MATERIALIZED ({pick_sql}), \
         {changed} AS (UPDATE {} SET {} FROM {pick} WHERE {} = {} RETURNING {}) \
         SELECT {list} FROM {changed} ORDER BY {}",
        cx.table(model, &done),
        assigns.join(", "),
        cx.column(&done, &key.name),
        cx.column(&pick, "k"),
        back.join(", "),
        sorted.join(", "),
        pick = cx.d.quote(&pick),
        changed = cx.d.quote(&changed),
    );
    Ok((sql, columns))
}
