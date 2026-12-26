//! Inserts of a script: one row, and many rows. SQLite runs one prepared insert for
//! each row (`Repeat::Each`): it has no network. MySQL writes many rows in blocks
//! (`Repeat::Block`), one trip for each block. For a counted key the blocks also make
//! the numbers of a block follow each other, so the driver can work them out.
//! MySQL has no RETURNING: the rows that are asked for are read back by their keys.

use v2_db::model::{Kind, Made, Model, ModelId};
use v2_db::op::{Owned, Put, Slot};
use v2_db::model::FieldId;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::script::{Arg, NewKeys, Repeat, Role};
use crate::script_build::{Raw, extra, item};
use crate::script_dialect::{Engine, ScriptDialect};
use crate::script_owner::{self, Source};
use crate::script_value::put_value;

/// Block sizes of MySQL, largest first: the driver runs them in this order.
const BLOCKS: [u16; 3] = [64, 8, 1];
/// The most placeholders that one prepared statement of MySQL or MariaDB takes.
const PLACEHOLDERS: usize = 65_535;

/// Where the key of a new row comes from.
fn new_keys(model: &Model, given: Option<NewKeys>) -> NewKeys {
    if let Some(keys) = given {
        return keys;
    }
    let key = &model.fields[usize::from(model.key.0)];
    if key.kind == Kind::Int && key.made == Some(Made::Key) {
        NewKeys::Counted
    } else {
        NewKeys::Unused
    }
}

/// `INSERT INTO "t" ("a", "b") VALUES (e1, e2)`, or the empty form for no field.
fn head(d: &dyn ScriptDialect, model: &Model, names: &[String]) -> String {
    let table = d.quote(&model.table);
    if names.is_empty() {
        return match d.engine() {
            Engine::MySql => format!("INSERT INTO {table} () VALUES ()"),
            Engine::Sqlite => format!("INSERT INTO {table} DEFAULT VALUES"),
        };
    }
    format!("INSERT INTO {table} ({})", names.join(", "))
}

/// The tenant value of the new row or rows, for the read-back.
enum Tenant {
    /// The model has none, or the plan writes none.
    None,
    One(Slot),
    List(Slot),
}

fn tenant_of<P>(model: &Model, values: &[(FieldId, P)], slot: impl Fn(&P) -> Option<Tenant>) -> Tenant {
    model
        .tenant
        .and_then(|id| values.iter().find(|(field, _)| *field == id))
        .and_then(|(_, value)| slot(value))
        .unwrap_or(Tenant::None)
}

/// The read-back of MySQL: the given fields and the key of the rows that were written.
fn read_back(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model: &Model,
    give: &[FieldId],
    key_kind: Kind,
    tenant: Tenant,
) -> Result<Raw, String> {
    let alias = cx.scope();
    let mut extras = Vec::new();
    let key = field_of(model, model.key)?;
    let mut names = Vec::with_capacity(give.len() + 1);
    let mut columns = Vec::with_capacity(give.len() + 1);
    for id in give {
        names.push(format!("{}.{}", d.quote(&alias), d.quote(&field_of(model, *id)?.name)));
        columns.push(Column::Field(*id));
    }
    let key_col = format!("{}.{}", d.quote(&alias), d.quote(&key.name));
    names.push(key_col.clone());
    columns.push(Column::Field(model.key));
    let marker = extra(&mut extras, Arg::Keys(key_kind));
    let mut cond = d.in_list(&key_col, &marker, key_kind);
    if let Some(id) = model.tenant {
        let f = field_of(model, id)?;
        let column = format!("{}.{}", d.quote(&alias), d.quote(&f.name));
        match tenant {
            Tenant::None => {}
            Tenant::One(slot) => {
                let value = cx.arg(slot, f.kind, false)?;
                cond = format!("{cond} AND {}", d.exact(&column, &value));
            }
            Tenant::List(slot) => {
                let list = cx.arg(slot, f.kind, true)?;
                cond = format!("{cond} AND {}", d.in_list(&column, &list, f.kind));
            }
        }
    }
    let sql = format!(
        "SELECT {} FROM {} AS {} WHERE {cond}",
        names.join(", "),
        d.quote(&model.table),
        d.quote(&alias)
    );
    Ok(Raw::once(sql, extras, Role::Read, columns))
}

/// One row. Returns the statements and the place of the key in the answer (none).
pub(crate) fn insert_one(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    values: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(Vec<Raw>, Option<u16>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() && !owned.is_empty() {
        return Err("a row with an owner needs the field that points to the owner".into());
    }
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
    let given = match values.iter().find(|(id, _)| *id == model.key) {
        Some((_, Put::Slot(slot))) => Some(NewKeys::Slot(slot.0)),
        Some(_) => return Err("the key of a new row must be a plain value".into()),
        None => None,
    };
    let keys = new_keys(model, given);
    let mut sql = head(d, model, &names);
    if !exprs.is_empty() {
        sql.push_str(&format!(" VALUES ({})", exprs.join(", ")));
    }
    if d.returning() && !give.is_empty() {
        let back: Vec<String> = give
            .iter()
            .map(|id| field_of(model, *id).map(|f| d.quote(&f.name)))
            .collect::<Result<_, _>>()?;
        sql.push_str(&format!(" RETURNING {}", back.join(", ")));
        let columns = give.iter().map(|id| Column::Field(*id)).collect();
        raws.push(Raw::once(sql, Vec::new(), Role::Insert { keys }, columns));
        return Ok((raws, None));
    }
    raws.push(Raw::once(sql, Vec::new(), Role::Insert { keys }, Vec::new()));
    if !give.is_empty() {
        if keys == NewKeys::Unused {
            return Err("a row that gives fields back needs its key: write the key or make it".into());
        }
        let key_kind = field_of(model, model.key)?.kind;
        let tenant = tenant_of(model, values, |put| match put {
            Put::Slot(slot) => Some(Tenant::One(*slot)),
            _ => None,
        });
        raws.push(read_back(cx, d, model, give, key_kind, tenant)?);
    }
    Ok((raws, None))
}

/// Many rows, one list for each field. The answer is in the order of the lists.
pub(crate) fn insert_many(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model_id: ModelId,
    values: &[(FieldId, Slot)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<(Vec<Raw>, Option<u16>), String> {
    let model = cx.model(model_id)?;
    if values.is_empty() {
        return Err("many rows need at least one field to write".into());
    }
    let mut raws = Vec::new();
    let mut names = Vec::with_capacity(values.len());
    let mut row_extras = Vec::new();
    let mut items = Vec::with_capacity(values.len());
    for (id, slot) in values {
        let f = field_of(model, *id)?;
        names.push(d.quote(&f.name));
        items.push(item(cx, &mut row_extras, *slot, f.kind)?);
    }
    for check in owned {
        let (_, slot) = values
            .iter()
            .find(|(id, _)| *id == check.field)
            .ok_or_else(|| "the owner field must be one of the written fields".to_owned())?;
        let kind = field_of(model, check.field)?.kind;
        let owner = cx.model(check.model)?;
        let nullable = field_of(model, check.field)?.nullable;
        let list = cx.arg(*slot, kind, true)?;
        script_owner::check(cx, d, owner, check, nullable, Source::List(list, kind), &mut raws)?;
    }
    let given = values
        .iter()
        .find(|(id, _)| *id == model.key)
        .map(|(_, slot)| NewKeys::Slot(slot.0));
    let keys = new_keys(model, given);
    let row = format!("({})", items.join(", "));
    let columns: Vec<Column> = give.iter().map(|id| Column::Field(*id)).collect();
    let returning = d.returning() && !give.is_empty();
    let mut tail = String::new();
    if returning {
        let back: Vec<String> = give
            .iter()
            .map(|id| field_of(model, *id).map(|f| d.quote(&f.name)))
            .collect::<Result<_, _>>()?;
        tail = format!(" RETURNING {}", back.join(", "));
    }
    let start = head(d, model, &names);
    let head_text = format!("{start} VALUES ");
    if d.engine() == Engine::MySql {
        // A size whose rows would pass the limit of one statement is left out.
        let fits = |rows: &u16| usize::from(*rows) * row_extras.len() <= PLACEHOLDERS;
        for rows in BLOCKS.into_iter().filter(fits) {
            raws.push(Raw {
                sql: format!("{head_text}\u{4}{row}\u{4}"),
                extras: row_extras.clone(),
                role: Role::Insert { keys },
                repeat: Repeat::Block { rows },
                columns: Vec::new(),
            });
        }
    } else {
        raws.push(Raw {
            sql: format!("{head_text}{row}{tail}"),
            extras: row_extras,
            role: Role::Insert { keys },
            repeat: Repeat::Each,
            columns: if returning { columns.clone() } else { Vec::new() },
        });
    }
    if returning {
        return Ok((raws, None));
    }
    if !give.is_empty() {
        if keys == NewKeys::Unused {
            return Err("rows that give fields back need their keys: write the key or make it".into());
        }
        let key_kind = field_of(model, model.key)?.kind;
        let tenant = tenant_of(model, values, |slot| Some(Tenant::List(*slot)));
        raws.push(read_back(cx, d, model, give, key_kind, tenant)?);
        return Ok((raws, Some(u16::try_from(give.len()).unwrap_or(u16::MAX))));
    }
    Ok((raws, None))
}
