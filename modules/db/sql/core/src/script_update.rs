//! Changes and deletes of a script. SQLite changes the rows of the filter in one
//! statement, with RETURNING for the given fields. MySQL cannot read its own table in
//! a subquery of the same statement (error 1093), and a change can make a row leave
//! the filter: so the rows are locked and read by their keys first (a `Keys` step),
//! then the statement changes exactly those keys. MySQL writes use the table name
//! as the alias, because an alias in UPDATE and DELETE is not in every version.

use v2_db::model::{FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Owned, Put, Slot};
use v2_db::plan::Sign;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::script::{Arg, Repeat, Role};
use crate::script_build::{Raw, extra, item};
use crate::script_dialect::{Engine, ScriptDialect};
use crate::script_owner::{self, Source};
use crate::script_value::{assign_order, put_value, reads};

type Out = Result<(Vec<Raw>, Option<u16>), String>;

/// The keys of the rows that `cond` finds, locked in the order of the key (MySQL).
/// The one column of the answer is the key.
fn lock_keys(d: &dyn ScriptDialect, model: &Model, key: FieldId, alias: &str, key_col: &str, cond: &str) -> Raw {
    let sql = format!(
        "SELECT {key_col} FROM {} WHERE {cond} ORDER BY {key_col} ASC{}",
        d.quote(&model.table),
        d.lock(alias, false)
    );
    Raw::once(sql, Vec::new(), Role::Keys, vec![Column::Field(key)])
}

/// The tenant condition of a filter, as a suffix ` AND ...`. A statement that works
/// by keys has it too: the keys come from a read of this tenant, and it stays so.
pub(crate) fn tenant_suffix(cx: &mut Cx<'_>, model: &Model, alias: &str, filter: &Filter) -> Result<String, String> {
    let Some(tenant) = model.tenant else {
        return Ok(String::new());
    };
    let is_tenant = |part: &&Filter| {
        matches!(part, Filter::Compare { field, sign: Sign::Equal, .. } if *field == tenant)
    };
    let found = match filter {
        Filter::All(parts) => parts.iter().find(is_tenant),
        other => Some(other).filter(is_tenant),
    };
    match found {
        Some(part) => Ok(format!(" AND {}", cx.filter(model, alias, part)?)),
        None => Ok(String::new()),
    }
}

/// True when the filter reads rows of `model` in a subquery.
fn reads_model(filter: &Filter, model: ModelId) -> bool {
    match filter {
        Filter::InRows { model: other, filter, .. } => *other == model || reads_model(filter, model),
        Filter::All(list) | Filter::Any(list) => list.iter().any(|item| reads_model(item, model)),
        Filter::Not(inner) => reads_model(inner, model),
        _ => false,
    }
}

/// `col IN (keys)` with the keys of the last `Keys` step.
pub(crate) fn by_keys(d: &dyn ScriptDialect, extras: &mut Vec<Arg>, column: &str, kind: Kind) -> String {
    let marker = extra(extras, Arg::Keys(kind));
    d.in_list(column, &marker, kind)
}

/// Changes the rows of `filter`. Owners are checked first, then the write.
pub(crate) fn update(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    filter: &Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Out {
    let model = cx.model(model_id)?;
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let mysql = d.engine() == Engine::MySql;
    let table = d.quote(&model.table);
    let alias = if mysql { model.table.to_string() } else { cx.scope() };
    let key = field_of(model, model.key)?;
    let key_col = format!("{}.{}", d.quote(&alias), d.quote(&key.name));
    let mut raws = Vec::new();
    for check in owned {
        let Some((_, put)) = set.iter().find(|(id, _)| *id == check.field) else {
            return Err("the owner field must be one of the written fields".into());
        };
        let kind = field_of(model, check.field)?.kind;
        let value = put_value(cx, d, model, None, put, kind)?;
        let owner = cx.model(check.model)?;
        let nullable = field_of(model, check.field)?.nullable;
        script_owner::check(cx, d, owner, check, nullable, Source::One(value), &mut raws)?;
    }
    let mut sets = Vec::with_capacity(set.len());
    for (id, put) in set {
        let f = field_of(model, *id)?;
        let value = put_value(cx, d, model, Some(&alias), put, f.kind)?;
        let mut read = Vec::new();
        reads(put, &mut read);
        sets.push((*id, format!("{} = {value}", d.quote(&f.name)), read));
    }
    let order: Vec<usize> = if mysql {
        let pairs: Vec<(FieldId, Vec<FieldId>)> = sets.iter().map(|(id, _, r)| (*id, r.clone())).collect();
        assign_order(&pairs)?
    } else {
        (0..sets.len()).collect()
    };
    let assigns: Vec<&str> = order.iter().map(|&i| sets[i].1.as_str()).collect();
    let cond = cx.filter(model, &alias, filter)?;
    let names = give
        .iter()
        .map(|id| field_of(model, *id).map(|f| d.quote(&f.name)))
        .collect::<Result<Vec<String>, String>>()?;
    let columns: Vec<Column> = give.iter().map(|id| Column::Field(*id)).collect();
    if !mysql {
        let target = format!("{table} AS {}", d.quote(&alias));
        let mut sql = format!("UPDATE {target} SET {} WHERE {cond}", assigns.join(", "));
        if !names.is_empty() {
            sql.push_str(&format!(" RETURNING {}", names.join(", ")));
        }
        raws.push(Raw::once(sql, Vec::new(), Role::Write, columns));
        return Ok((raws, None));
    }
    raws.push(lock_keys(d, model, model.key, &alias, &key_col, &cond));
    let tenant = tenant_suffix(cx, model, &alias, filter)?;
    let mut extras = Vec::new();
    let keys = by_keys(d, &mut extras, &key_col, key.kind);
    let sql = format!("UPDATE {table} SET {} WHERE {keys}{tenant}", assigns.join(", "));
    raws.push(Raw::once(sql, extras, Role::Write, Vec::new()));
    if !give.is_empty() {
        let mut extras = Vec::new();
        let keys = by_keys(d, &mut extras, &key_col, key.kind);
        let mut with_key = names.clone();
        with_key.push(key_col.clone());
        let sql = format!("SELECT {} FROM {table} WHERE {keys}{tenant}", with_key.join(", "));
        let mut back = columns;
        back.push(Column::Field(model.key));
        raws.push(Raw::once(sql, extras, Role::Read, back));
    }
    Ok((raws, None))
}

/// Changes many rows, each with its own values. The keys come first, locked in order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_many(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    filter: &Filter,
    key_slot: Slot,
    set: &[(FieldId, Slot)],
    owned: &[Owned],
    bump: Option<FieldId>,
) -> Out {
    let model = cx.model(model_id)?;
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let key = field_of(model, model.key)?;
    let mysql = d.engine() == Engine::MySql;
    let table = d.quote(&model.table);
    let mut raws = Vec::new();
    for check in owned {
        let Some((_, slot)) = set.iter().find(|(id, _)| *id == check.field) else {
            return Err("the owner field must be one of the written fields".into());
        };
        let kind = field_of(model, check.field)?.kind;
        let list = cx.arg(*slot, kind, true)?;
        let owner = cx.model(check.model)?;
        let nullable = field_of(model, check.field)?.nullable;
        script_owner::check(cx, d, owner, check, nullable, Source::List(list, kind), &mut raws)?;
    }
    let alias = if mysql { model.table.to_string() } else { cx.scope() };
    let key_col = format!("{}.{}", d.quote(&alias), d.quote(&key.name));
    let cond = cx.filter(model, &alias, filter)?;
    if !mysql {
        // One row at a time: a filter that reads this table would see the rows that
        // are changed already. So the keys are read first, before any change.
        let rows_first = reads_model(filter, model_id);
        if rows_first {
            let list = cx.arg(key_slot, key.kind, true)?;
            let sql = format!(
                "SELECT {key_col} FROM {table} AS {} WHERE ({cond}) AND {} ORDER BY {key_col} ASC",
                d.quote(&alias),
                d.in_list(&key_col, &list, key.kind)
            );
            raws.push(Raw::once(sql, Vec::new(), Role::Keys, vec![Column::Field(model.key)]));
        }
        let mut extras = Vec::new();
        let key_item = item(cx, &mut extras, key_slot, key.kind)?;
        let mut assigns = Vec::with_capacity(set.len());
        for (id, slot) in set {
            let f = field_of(model, *id)?;
            let value = item(cx, &mut extras, *slot, f.kind)?;
            assigns.push(format!("{} = {value}", d.quote(&f.name)));
        }
        if let Some(id) = bump {
            let name = d.quote(&field_of(model, id)?.name);
            assigns.push(format!("{name} = {name} + 1"));
        }
        let rows = if rows_first {
            let keys = by_keys(d, &mut extras, &key_col, key.kind);
            format!("{keys}{}", tenant_suffix(cx, model, &alias, filter)?)
        } else {
            format!("({cond})")
        };
        let sql = format!(
            "UPDATE {table} AS {} SET {} WHERE ({}) AND {rows}",
            d.quote(&alias),
            assigns.join(", "),
            d.equal(&key_col, &key_item, key.kind)
        );
        raws.push(Raw {
            sql,
            extras,
            role: Role::Write,
            repeat: Repeat::Each,
            columns: Vec::new(),
        });
        return Ok((raws, None));
    }
    let key_list = cx.arg(key_slot, key.kind, true)?;
    let locked = format!(
        "SELECT {key_col} FROM {table} WHERE ({cond}) AND {} ORDER BY {key_col} ASC{}",
        d.in_list(&key_col, &key_list, key.kind),
        d.lock(&alias, false)
    );
    raws.push(Raw::once(locked, Vec::new(), Role::Keys, vec![Column::Field(model.key)]));
    // Every list side by side: the key first, then the values in the order of `set`.
    let mut pairs = vec![(key_slot.0, key.kind)];
    let mut names = vec![("n0".to_owned(), key.kind)];
    let mut assigns = Vec::with_capacity(set.len());
    for (i, (id, slot)) in set.iter().enumerate() {
        let f = field_of(model, *id)?;
        cx.register(*slot, f.kind, true)?;
        pairs.push((slot.0, f.kind));
        names.push((format!("n{}", i + 1), f.kind));
        assigns.push(format!("{table}.{} = {}.{}", d.quote(&f.name), d.quote("jt"), d.quote(&format!("n{}", i + 1))));
    }
    if let Some(id) = bump {
        let name = d.quote(&field_of(model, id)?.name);
        assigns.push(format!("{table}.{name} = {table}.{name} + 1"));
    }
    let tenant = tenant_suffix(cx, model, &alias, filter)?;
    let mut extras = Vec::new();
    let rows = extra(&mut extras, Arg::Rows(pairs));
    let join = d.json_rows(&rows, &names, "jt");
    let keys = by_keys(d, &mut extras, &key_col, key.kind);
    let sql = format!(
        "UPDATE {table} JOIN {join} ON {} SET {} WHERE {keys}{tenant}",
        d.equal(&key_col, "\"jt\".\"n0\"", key.kind),
        assigns.join(", ")
    );
    raws.push(Raw::once(sql, extras, Role::Write, Vec::new()));
    Ok((raws, None))
}

/// Deletes the rows of `filter`.
pub(crate) fn delete(cx: &mut Cx<'_>, d: &dyn ScriptDialect, model_id: ModelId, filter: &Filter) -> Out {
    let model = cx.model(model_id)?;
    let key = field_of(model, model.key)?;
    if d.engine() != Engine::MySql {
        let alias = cx.scope();
        let cond = cx.filter(model, &alias, filter)?;
        let sql = format!("DELETE FROM {} AS {} WHERE {cond}", d.quote(&model.table), d.quote(&alias));
        return Ok((vec![Raw::once(sql, Vec::new(), Role::Write, Vec::new())], None));
    }
    let alias = model.table.to_string();
    let cond = cx.filter(model, &alias, filter)?;
    let key_col = format!("{}.{}", d.quote(&alias), d.quote(&key.name));
    let lock = lock_keys(d, model, model.key, &alias, &key_col, &cond);
    let tenant = tenant_suffix(cx, model, &alias, filter)?;
    let mut extras = Vec::new();
    let keys = by_keys(d, &mut extras, &key_col, key.kind);
    let sql = format!("DELETE FROM {} WHERE {keys}{tenant}", d.quote(&model.table));
    Ok((vec![lock, Raw::once(sql, extras, Role::Write, Vec::new())], None))
}
