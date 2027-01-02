//! Writes: one row, many rows, changes and deletes.
//!
//! Lists go into one statement through `unnest`, so the text is the same for
//! any number of rows. Names inside those statements are our own (`v0`, `v1`),
//! never a field name, so a field called `k` or `val` cannot clash.

use v2_db::model::{FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Owned, Put, Slot};
use v2_db::plan::Math;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};

/// One row. `give` are the fields that come back. With `owned`, a missing
/// owner makes no row, and the driver answers `Missing`.
pub(crate) fn insert(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    values: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() && !owned.is_empty() {
        return Err("a row with an owner needs the field that points to the owner".into());
    }
    let mut names = Vec::with_capacity(values.len());
    let mut exprs = Vec::with_capacity(values.len());
    for (id, put) in values {
        let f = field_of(model, *id)?;
        names.push(cx.d.quote(&f.name));
        exprs.push(put_value(cx, model, None, put, f.kind)?);
    }
    let mut checks = Vec::with_capacity(owned.len());
    for check in owned {
        let key = owned_value(values, &exprs, check)?;
        checks.push(owner_exists(cx, check, &key, field_of(model, check.field)?.nullable)?);
    }
    let mut sql = format!("INSERT INTO {} ", cx.d.quote(&model.table));
    if values.is_empty() {
        sql.push_str("DEFAULT VALUES");
    } else {
        sql.push_str(&format!("({}) SELECT {}", names.join(", "), exprs.join(", ")));
        if !checks.is_empty() {
            sql.push_str(&format!(" WHERE {}", checks.join(" AND ")));
        }
    }
    let (returning, columns) = returning_fields(cx, model, None, give)?;
    sql.push_str(&returning);
    Ok((sql, columns))
}

/// Many rows in one statement. Each slot holds a list; all lists have one length.
/// The rows come back in the order of the lists.
pub(crate) fn insert_many(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    values: &[(FieldId, Slot)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() {
        return Err("many rows need at least one field to write".into());
    }
    let source = cx.scope();
    let mut args = Vec::with_capacity(values.len());
    let mut names = Vec::with_capacity(values.len() + 1);
    let mut names_in_table = Vec::with_capacity(values.len());
    let mut selects = Vec::with_capacity(values.len());
    for (i, (id, slot)) in values.iter().enumerate() {
        let f = field_of(model, *id)?;
        args.push(cx.arg(*slot, f.kind, true)?);
        names.push(format!("v{i}"));
        names_in_table.push(cx.d.quote(&f.name));
        selects.push(cx.column(&source, &format!("v{i}")));
    }
    names.push("o".to_owned());
    let mut checks = Vec::with_capacity(owned.len());
    for check in owned {
        let index = values
            .iter()
            .position(|(id, _)| *id == check.field)
            .ok_or_else(|| "the owner field must be one of the written fields".to_owned())?;
        let key = cx.column(&source, &format!("v{index}"));
        let check = &of_one_row(cx, check, values[index].1)?;
        checks.push(owner_exists(cx, check, &key, field_of(model, check.field)?.nullable)?);
    }
    let from = match args.first() {
        // PostgreSQL does not know the length of a list before the run. It guesses ten rows
        // with a look at the owner for each, finds a plan for the real list cheaper, and
        // plans every run anew. Of an unknown limit it expects a tenth: one row, and it
        // keeps the plan, which is the same for any number of rows.
        Some(first) if !checks.is_empty() => format!(
            "(SELECT * FROM {} LIMIT cardinality({first})) AS {}",
            cx.d.lists(&args, "x", &names, true),
            cx.d.quote(&source)
        ),
        _ => cx.d.lists(&args, &source, &names, true),
    };
    let mut sql = format!(
        "INSERT INTO {} ({}) SELECT {} FROM {from}",
        cx.d.quote(&model.table),
        names_in_table.join(", "),
        selects.join(", ")
    );
    if !checks.is_empty() {
        sql.push_str(&format!(" WHERE {}", checks.join(" AND ")));
    }
    // The position makes the order of the rows, and so the order of the answer.
    sql.push_str(&format!(" ORDER BY {}", cx.column(&source, "o")));
    let (returning, columns) = returning_fields(cx, model, None, give)?;
    sql.push_str(&returning);
    Ok((sql, columns))
}

/// Changes the rows of `filter`. With `owned` the owner check is one row, read
/// first, and the answer says whether it was there.
pub(crate) fn update(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let mut assigns = Vec::with_capacity(set.len());
    for (id, put) in set {
        let f = field_of(model, *id)?;
        let value = put_value(cx, model, Some(&alias), put, f.kind)?;
        assigns.push(format!("{} = {value}", cx.d.quote(&f.name)));
    }
    let cond = cx.filter(model, &alias, filter)?;
    let target = format!("{} AS {}", cx.d.quote(&model.table), cx.d.quote(&alias));
    if owned.is_empty() {
        let (returning, columns) = returning_fields(cx, model, Some(&alias), give)?;
        let sql = format!(
            "UPDATE {target} SET {} WHERE {cond}{returning}",
            assigns.join(", ")
        );
        return Ok((sql, columns));
    }
    // The owner check is its own row: `ok` says whether the owner was there.
    // Its row lock lasts to the end of the transaction. It runs before the
    // update, so its value cannot name a column of the row.
    let mut own_parts = Vec::with_capacity(owned.len());
    let own = cx.scope();
    let ch = cx.scope();
    for check in owned {
        let put = set_put(set, check)?;
        let key = put_value(cx, model, None, put, field_of(model, check.field)?.kind)?;
        own_parts.push(owner_exists(cx, check, &key, field_of(model, check.field)?.nullable)?);
    }
    let own_ok = own_parts.join(" AND ");
    let mut columns = vec![Column::Owner, Column::Changed];
    let mut marks = vec!["1 AS \"c0\"".to_owned()];
    for (i, id) in give.iter().enumerate() {
        let f = field_of(model, *id)?;
        marks.push(format!("{} AS \"c{}\"", cx.column(&alias, &f.name), i + 1));
        columns.push(Column::Field(*id));
    }
    let mut outer = vec![format!("{}.\"ok\"", cx.d.quote(&own))];
    for i in 0..marks.len() {
        outer.push(format!("{}.\"c{i}\"", cx.d.quote(&ch)));
    }
    let sql = format!(
        "WITH {own} AS MATERIALIZED (SELECT {own_ok} AS \"ok\"), \
         {ch} AS (UPDATE {target} SET {} WHERE ({cond}) AND (SELECT \"ok\" FROM {}) \
         RETURNING {}) \
         SELECT {} FROM {} LEFT JOIN {} ON TRUE",
        assigns.join(", "),
        cx.d.quote(&own),
        marks.join(", "),
        outer.join(", "),
        cx.d.quote(&own),
        cx.d.quote(&ch),
    );
    Ok((sql, columns))
}

/// Many rows, each with its own values. `key` picks the row. The rows are
/// locked in the order of the key, so two requests cannot wait for each other.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_many(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
    key: Slot,
    set: &[(FieldId, Slot)],
    owned: &[Owned],
    bump: Option<FieldId>,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let key_field = field_of(model, model.key)?;
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let source = cx.scope();
    let row = cx.scope();
    let locked = cx.scope();
    let mut args = vec![cx.arg(key, key_field.kind, true)?];
    let mut names = vec!["v0".to_owned()];
    let mut assigns = Vec::with_capacity(set.len());
    for (i, (id, slot)) in set.iter().enumerate() {
        let f = field_of(model, *id)?;
        args.push(cx.arg(*slot, f.kind, true)?);
        names.push(format!("v{}", i + 1));
        assigns.push(format!(
            "{} = {}",
            cx.d.quote(&f.name),
            cx.column(&source, &format!("v{}", i + 1))
        ));
    }
    if let Some(id) = bump {
        let name = &field_of(model, id)?.name;
        assigns.push(format!("{} = {} + 1", cx.d.quote(name), cx.column(&row, name)));
    }
    let table = cx.table(model, &row);
    let key_column = cx.column(&row, &key_field.name);
    let cond = cx.filter(model, &row, filter)?;
    let mut checks = Vec::with_capacity(owned.len());
    for check in owned {
        let index = set
            .iter()
            .position(|(id, _)| *id == check.field)
            .ok_or_else(|| "the owner field must be one of the written fields".to_owned())?;
        let value = cx.column(&source, &format!("v{}", index + 1));
        let check = &of_one_row(cx, check, set[index].1)?;
        checks.push(owner_exists(cx, check, &value, field_of(model, check.field)?.nullable)?);
    }
    let mut where_parts = vec![
        format!("{key_column} = {}", cx.column(&source, "v0")),
        format!(
            "{key_column} IN (SELECT {} FROM {})",
            cx.d.quote(&key_field.name),
            cx.d.quote(&locked)
        ),
    ];
    where_parts.extend(checks);
    let lock = cx.d.lock(&row, false);
    let sql = format!(
        "WITH {source} AS MATERIALIZED (SELECT * FROM {}), \
         {locked} AS MATERIALIZED (SELECT {key_column} AS {} FROM {table} \
         JOIN {} ON {key_column} = {} WHERE {cond} ORDER BY {key_column} ASC{lock}) \
         UPDATE {table} SET {} FROM {} WHERE {cond} AND {}",
        cx.d.lists(&args, "x", &names, false),
        cx.d.quote(&key_field.name),
        cx.d.quote(&source),
        cx.column(&source, "v0"),
        assigns.join(", "),
        cx.d.quote(&source),
        where_parts.join(" AND "),
    );
    Ok((sql, Vec::new()))
}

/// Rows of `filter` are gone. Use `Update` with the deleted field for a soft delete.
pub(crate) fn delete(
    cx: &mut Cx<'_>,
    model_id: ModelId,
    filter: &Filter,
) -> Result<(String, Vec<Column>), String> {
    let model = cx.model(model_id)?;
    let alias = cx.scope();
    let cond = cx.filter(model, &alias, filter)?;
    let sql = format!("DELETE FROM {} WHERE {cond}", cx.table(model, &alias));
    Ok((sql, Vec::new()))
}

/// The value that the owner must have: the rendered value of the owned field.
pub(crate) fn owned_value(values: &[(FieldId, Put)], exprs: &[String], check: &Owned) -> Result<String, String> {
    values
        .iter()
        .position(|(id, _)| *id == check.field)
        .map(|i| exprs[i].clone())
        .ok_or_else(|| "the owner field must be one of the written fields".to_owned())
}

/// The put of the owned field in an update.
fn set_put<'p>(set: &'p [(FieldId, Put)], check: &Owned) -> Result<&'p Put, String> {
    set.iter()
        .find(|(id, _)| *id == check.field)
        .map(|(_, put)| put)
        .ok_or_else(|| "the owner field must be one of the written fields".to_owned())
}

/// The owner check of one row out of a list. That the key of the owner is in the list is
/// true for every row of the list, and asking it would read the whole list for each row.
/// The rules beside it stay: the tenant, the deleted mark and `only`.
fn of_one_row(cx: &Cx<'_>, check: &Owned, list: Slot) -> Result<Owned, String> {
    let key = cx.model(check.model)?.key;
    let mut check = check.clone();
    if let Filter::All(parts) = &mut check.filter {
        parts.retain(|part| *part != Filter::In { field: key, slot: list });
    }
    Ok(check)
}

/// `EXISTS` for the owner row: its key is `key`, and it must match the filter
/// of the check. Takes a shared lock until the end of the transaction. An optional
/// link (`nullable`) that is empty has no owner to check: `key IS NULL` passes.
pub(crate) fn owner_exists(cx: &mut Cx<'_>, check: &Owned, key: &str, nullable: bool) -> Result<String, String> {
    let owner = cx.model(check.model)?;
    let alias = cx.scope();
    let key_field = field_of(owner, owner.key)?;
    let cond = cx.filter(owner, &alias, &check.filter)?;
    let exists = format!(
        "EXISTS (SELECT 1 FROM {} WHERE {} = {key} AND ({cond}){})",
        cx.table(owner, &alias),
        cx.column(&alias, &key_field.name),
        cx.d.lock(&alias, true)
    );
    if nullable {
        Ok(format!("({key} IS NULL OR {exists})"))
    } else {
        Ok(exists)
    }
}

/// The value of a put. `row` is the scope of the row being changed: a column
/// needs it, and an insert has none.
pub(crate) fn put_value(
    cx: &mut Cx<'_>,
    model: &Model,
    row: Option<&str>,
    put: &Put,
    kind: Kind,
) -> Result<String, String> {
    match put {
        Put::Slot(slot) => cx.arg(*slot, kind, false),
        Put::Clock(plus) => cx.clock(*plus),
        Put::Column(id) => {
            let f = field_of(model, *id)?;
            match row {
                Some(alias) => Ok(cx.column(alias, &f.name)),
                None => Err(format!("a new row cannot use the value of {}", f.name)),
            }
        }
        Put::Math { op, left, right } => {
            let l = put_value(cx, model, row, left, kind)?;
            let r = put_value(cx, model, row, right, kind)?;
            Ok(format!("({l} {} {r})", math_sign(*op)))
        }
    }
}

fn math_sign(op: Math) -> &'static str {
    match op {
        Math::Add => "+",
        Math::Sub => "-",
        Math::Mul => "*",
    }
}

/// ` RETURNING ...` with the fields, or nothing when no field comes back.
/// `row` is the scope of an update; an insert has none, so its names are plain.
fn returning_fields(
    cx: &mut Cx<'_>,
    model: &Model,
    row: Option<&str>,
    give: &[FieldId],
) -> Result<(String, Vec<Column>), String> {
    if give.is_empty() {
        return Ok((String::new(), Vec::new()));
    }
    let mut names = Vec::with_capacity(give.len());
    let mut columns = Vec::with_capacity(give.len());
    for id in give {
        let f = field_of(model, *id)?;
        names.push(match row {
            Some(alias) => cx.column(alias, &f.name),
            None => cx.d.quote(&f.name),
        });
        columns.push(Column::Field(*id));
    }
    Ok((format!(" RETURNING {}", names.join(", ")), columns))
}
