//! `put` as a script, without `ON DUPLICATE KEY` and `ON CONFLICT`: find the row
//! (locked where the database has locks), add it when it is not there, else
//! change it, then read it. "Was it new" is known from whether the add ran.
//!
//! MySQL's `ON DUPLICATE KEY UPDATE` reacts to every unique key and cannot say
//! here whether a row was added (the connection counts found rows). A plain
//! INSERT fails on every unique key instead, and only a row that has the values
//! of `on` is then taken as the found one.

use v2_db::model::{FieldId, Kind, ModelId};
use v2_db::op::{Filter, Owned, Put};

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::script::{Arg, Role};
use crate::script_build::{Raw, extra};
use crate::script_dialect::{Engine, ScriptDialect};
use crate::script_owner::{self, Source};
use crate::script_value::{assign_order, put_value, reads};

#[allow(clippy::too_many_arguments)]
pub(crate) fn put(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    values: &[(FieldId, Put)],
    find: &Filter,
    guard: &Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(Vec<Raw>, Option<u16>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() {
        return Err("a put needs its values".into());
    }
    let mysql = d.engine() == Engine::MySql;
    let alias = if mysql { model.table.to_string() } else { cx.scope() };
    let table = d.quote(&model.table);
    let target = if mysql { table.clone() } else { format!("{table} AS {}", d.quote(&alias)) };
    let key = field_of(model, model.key)?;
    let mut raws = Vec::new();

    let mut names = Vec::with_capacity(values.len());
    let mut exprs = Vec::with_capacity(values.len());
    for (id, put) in values {
        let f = field_of(model, *id)?;
        names.push(d.quote(&f.name));
        exprs.push(put_value(cx, d, model, None, put, f.kind)?);
    }
    for check in owned {
        let index = values
            .iter()
            .position(|(id, _)| *id == check.field)
            .ok_or_else(|| "the owner field must be one of the written fields".to_owned())?;
        let owner = cx.model(check.model)?;
        let nullable = field_of(model, check.field)?.nullable;
        script_owner::check(cx, d, owner, check, nullable, Source::One(exprs[index].clone()), &mut raws)?;
    }

    // The row with the same values in `on`, that the tenant and deleted rules allow.
    let same = format!(
        "({}) AND ({})",
        cx.filter(model, &alias, guard)?,
        cx.filter(model, &alias, find)?
    );
    let sql = format!(
        "SELECT {}.{} FROM {table} AS {} WHERE {same}{}",
        d.quote(&alias),
        d.quote(&key.name),
        d.quote(&alias),
        d.lock(&alias, false),
    );
    raws.push(Raw::once(sql, Vec::new(), Role::Find, vec![Column::Field(model.key)]));

    let sql = format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), exprs.join(", "));
    raws.push(Raw::once(sql, Vec::new(), Role::AddNew, Vec::new()));

    if !set.is_empty() {
        let mut sets = Vec::with_capacity(set.len());
        for (id, put) in set {
            let f = field_of(model, *id)?;
            let value = put_value(cx, d, model, Some(&alias), put, f.kind)?;
            let mut read = Vec::new();
            reads(put, &mut read);
            sets.push((*id, format!("{} = {value}", d.quote(&f.name)), read));
        }
        let at: Vec<usize> = if mysql {
            let pairs: Vec<(FieldId, Vec<FieldId>)> = sets.iter().map(|(id, _, read)| (*id, read.clone())).collect();
            assign_order(&pairs)?
        } else {
            (0..sets.len()).collect()
        };
        let assigns: Vec<&str> = at.iter().map(|&i| sets[i].1.as_str()).collect();
        // The values of `set` stand before the condition in the text.
        let again = format!(
            "({}) AND ({})",
            cx.filter(model, &alias, guard)?,
            cx.filter(model, &alias, find)?
        );
        let sql = format!("UPDATE {target} SET {} WHERE {again}", assigns.join(", "));
        raws.push(Raw::once(sql, Vec::new(), Role::ChangeFound, Vec::new()));
    }

    let mut back = Vec::with_capacity(give.len() + 1);
    let mut columns = Vec::with_capacity(give.len() + 1);
    for id in give {
        back.push(format!("{}.{}", d.quote(&alias), d.quote(&field_of(model, *id)?.name)));
        columns.push(Column::Field(*id));
    }
    let mut extras = Vec::new();
    back.push(extra(&mut extras, Arg::Added));
    columns.push(Column::Number(Kind::Bool));
    let same = format!(
        "({}) AND ({})",
        cx.filter(model, &alias, guard)?,
        cx.filter(model, &alias, find)?
    );
    let sql = format!("SELECT {} FROM {table} AS {} WHERE {same}", back.join(", "), d.quote(&alias));
    raws.push(Raw::once(sql, extras, Role::Read, columns));
    Ok((raws, None))
}
