//! `script`: one `Op` as the statements of a database that cannot write a whole
//! `Op` in one statement (SQLite, MySQL). Reads share the text of PostgreSQL's
//! reads; writes are in `script_insert` and `script_update`.

use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::page;
use crate::read;
use crate::script::{Role, Script};
use crate::script_build::{Raw, finish};
use crate::script_dialect::ScriptDialect;
use crate::script_insert;
use crate::script_put;
use crate::script_take;
use crate::script_update;

/// Turns `op` into the statements of `dialect`.
///
/// # Errors
/// The op does not fit the catalog, or the database cannot do it (the text says what
/// to write instead). Nothing is sent to a database here.
pub fn script(catalog: &Catalog, op: &Op, dialect: &dyn ScriptDialect) -> Result<Script, String> {
    let mut cx = Cx::new(catalog, dialect);
    let (raws, sort_by_key) = match op {
        Op::Select {
            model,
            fields,
            filter,
            order,
            limit,
            lock,
        } => {
            let (sql, columns) = read::select(&mut cx, *model, fields, filter, order, *limit, *lock)?;
            (vec![Raw::once(sql, Vec::new(), Role::Read, columns)], None)
        }
        Op::Lock { model, filter } => lock(&mut cx, dialect, *model, filter)?,
        Op::Counts { model, filter, marks } => {
            let (sql, columns) = read::counts(&mut cx, *model, filter, marks)?;
            (vec![Raw::once(sql, Vec::new(), Role::Read, columns)], None)
        }
        Op::Group {
            model,
            filter,
            by,
            sums,
            order,
            limit,
        } => {
            let (sql, columns) = read::group(&mut cx, *model, filter, by, sums, order, *limit)?;
            (vec![Raw::once(sql, Vec::new(), Role::Read, columns)], None)
        }
        Op::Page {
            model,
            fields,
            filter,
            order,
            after,
            limit,
        } => {
            let (sql, columns) = page::page(&mut cx, *model, fields, filter, order, after, *limit)?;
            (vec![Raw::once(sql, Vec::new(), Role::Read, columns)], None)
        }
        Op::Insert {
            model,
            values,
            owned,
            give,
        } => script_insert::insert_one(&mut cx, dialect, *model, values, owned, give)?,
        Op::InsertMany {
            model,
            values,
            owned,
            give,
        } => script_insert::insert_many(&mut cx, dialect, *model, values, owned, give)?,
        Op::Update {
            model,
            filter,
            set,
            owned,
            give,
        } => script_update::update(&mut cx, dialect, *model, filter, set, owned, give)?,
        Op::UpdateMany {
            model,
            filter,
            key,
            set,
            owned, bump,
        } => script_update::update_many(&mut cx, dialect, *model, filter, *key, set, owned, *bump)?,
        Op::Delete { model, filter } => script_update::delete(&mut cx, dialect, *model, filter)?,
        Op::Fixed { .. } => return Err("db.fixed runs on PostgreSQL only; give the module a PostgreSQL database".into()),
        Op::Take {
            model,
            fields,
            filter,
            order,
            limit,
            set,
        } => script_take::take(&mut cx, dialect, *model, fields, filter, order, *limit, set)?,
        Op::Upsert {
            model,
            values,
            find,
            guard,
            set,
            owned,
            give,
            ..
        } => script_put::put(&mut cx, dialect, *model, values, find, guard, set, owned, give)?,
    };
    let binds = cx.finish()?;
    let steps = raws
        .into_iter()
        .map(|raw| finish(raw, &binds))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Script { steps, sort_by_key })
}

/// Locks the rows of the filter by their keys. SQLite has no row locks: no statement.
fn lock(
    cx: &mut Cx<'_>,
    dialect: &dyn ScriptDialect,
    model_id: v2_db::model::ModelId,
    filter: &v2_db::op::Filter,
) -> Result<(Vec<Raw>, Option<u16>), String> {
    if !dialect.row_locks() {
        return Ok((Vec::new(), None));
    }
    let model = cx.model(model_id)?;
    let key = field_of(model, model.key)?;
    let alias = cx.scope();
    let cond = cx.filter(model, &alias, filter)?;
    let key_col = format!("{}.{}", dialect.quote(&alias), dialect.quote(&key.name));
    let sql = format!(
        "SELECT {key_col} FROM {} AS {} WHERE {cond} ORDER BY {key_col} ASC{}",
        dialect.quote(&model.table),
        dialect.quote(&alias),
        dialect.lock(&alias, false)
    );
    Ok((vec![Raw::once(sql, Vec::new(), Role::Keys, vec![Column::Field(model.key)])], None))
}
