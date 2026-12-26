//! `take` as a script: the keys of free rows are read and locked (MySQL and
//! MariaDB: `FOR UPDATE SKIP LOCKED`; SQLite has one writer), those rows are
//! changed, and then read. The driver puts the rows in the order of the keys, so
//! the answer is in the order of the values from before the change.
//!
//! MySQL locks every row that it reads for the order: without an index on the
//! condition and the order, one worker can hold more rows than its limit, and
//! the others get nothing from those until it ends.

use v2_db::model::{FieldId, Kind, ModelId};
use v2_db::op::{Filter, Put, Slot};
use v2_db::plan::Order;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::read::order_list;
use crate::script::Role;
use crate::script_build::Raw;
use crate::script_dialect::{Engine, ScriptDialect};
use crate::script_update::{by_keys, tenant_suffix};
use crate::script_value::{assign_order, put_value, reads};
use crate::take::with_key;

#[allow(clippy::too_many_arguments)]
pub(crate) fn take(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    fields: &[FieldId],
    filter: &Filter,
    order: &[Order],
    limit: Slot,
    set: &[(FieldId, Put)],
) -> Result<(Vec<Raw>, Option<u16>), String> {
    let model = cx.model(model_id)?;
    if set.is_empty() {
        return Err("say what to change: a take needs at least one field".into());
    }
    let mysql = d.engine() == Engine::MySql;
    // MySQL writes take the table name as the alias, as the other scripts do.
    let alias = if mysql { model.table.to_string() } else { cx.scope() };
    let table = d.quote(&model.table);
    let key = field_of(model, model.key)?;
    let key_col = format!("{}.{}", d.quote(&alias), d.quote(&key.name));

    let row = cx.scope();
    let cond = cx.filter(model, &row, filter)?;
    let ordered = order_list(cx, model, &row, &with_key(order, model.key))?;
    let limit = cx.arg(limit, Kind::Int, false)?;
    let pick = format!(
        "SELECT {} FROM {} WHERE {cond}{ordered} LIMIT {limit}{}",
        cx.column(&row, &key.name),
        cx.table(model, &row),
        d.skip_locked(&row)
    );
    let mut raws = vec![Raw::once(pick, Vec::new(), Role::Keys, vec![Column::Field(model.key)])];

    let mut sets = Vec::with_capacity(set.len());
    for (id, put) in set {
        let f = field_of(model, *id)?;
        let value = put_value(cx, d, model, Some(&alias), put, f.kind)?;
        let mut read = Vec::new();
        reads(put, &mut read);
        sets.push((*id, format!("{} = {value}", d.quote(&f.name)), read));
    }
    // MySQL sees the new values from left to right: see `assign_order`.
    let at: Vec<usize> = if mysql {
        let pairs: Vec<(FieldId, Vec<FieldId>)> = sets.iter().map(|(id, _, read)| (*id, read.clone())).collect();
        assign_order(&pairs)?
    } else {
        (0..sets.len()).collect()
    };
    let assigns: Vec<&str> = at.iter().map(|&i| sets[i].1.as_str()).collect();
    let tenant = tenant_suffix(cx, model, &alias, filter)?;
    let target = if mysql { table.clone() } else { format!("{table} AS {}", d.quote(&alias)) };
    let mut extras = Vec::new();
    let keys = by_keys(d, &mut extras, &key_col, key.kind);
    let sql = format!("UPDATE {target} SET {} WHERE {keys}{tenant}", assigns.join(", "));
    raws.push(Raw::once(sql, extras, Role::Write, Vec::new()));

    let mut names = Vec::with_capacity(fields.len() + 1);
    let mut columns = Vec::with_capacity(fields.len() + 1);
    for id in fields {
        names.push(format!("{}.{}", d.quote(&alias), d.quote(&field_of(model, *id)?.name)));
        columns.push(Column::Field(*id));
    }
    // The key is read last: the driver sorts the rows by it.
    let sort = u16::try_from(names.len()).map_err(|_| "too many fields".to_owned())?;
    names.push(key_col.clone());
    columns.push(Column::Field(model.key));
    let mut extras = Vec::new();
    let keys = by_keys(d, &mut extras, &key_col, key.kind);
    let from = if mysql { table } else { target };
    let sql = format!("SELECT {} FROM {from} WHERE {keys}{tenant}", names.join(", "));
    raws.push(Raw::once(sql, extras, Role::Read, columns));
    Ok((raws, Some(sort)))
}
