//! Turns one `Op` into SQL for a dialect. This is the only entry point that
//! the drivers use. It runs at startup, never on a request.

use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::compiled::Compiled;
use crate::cx::Cx;
use crate::dialect::Dialect;
use crate::{page, put, read, take, write};

/// Compiles `op` for `dialect`.
///
/// # Errors
/// The op does not fit the catalog, or it uses a value in two kinds, or it
/// leaves a slot out. The text says what to change in the plan.
pub fn compile(catalog: &Catalog, op: &Op, dialect: &dyn Dialect) -> Result<Compiled, String> {
    let mut cx = Cx::new(catalog, dialect);
    let (sql, columns) = match op {
        Op::Select {
            model,
            fields,
            filter,
            order,
            limit,
            lock,
        } => read::select(&mut cx, *model, fields, filter, order, *limit, *lock)?,
        Op::Lock { model, filter } => read::lock(&mut cx, *model, filter)?,
        Op::Counts {
            model,
            filter,
            marks,
        } => read::counts(&mut cx, *model, filter, marks)?,
        Op::Group {
            model,
            filter,
            by,
            sums,
            order,
            limit,
        } => read::group(&mut cx, *model, filter, by, sums, order, *limit)?,
        Op::Page {
            model,
            fields,
            filter,
            order,
            after,
            limit,
        } => page::page(&mut cx, *model, fields, filter, order, after, *limit)?,
        Op::Insert {
            model,
            values,
            owned,
            give,
        } => write::insert(&mut cx, *model, values, owned, give)?,
        Op::InsertMany {
            model,
            values,
            owned,
            give,
        } => write::insert_many(&mut cx, *model, values, owned, give)?,
        Op::Update {
            model,
            filter,
            set,
            owned,
            give,
        } => write::update(&mut cx, *model, filter, set, owned, give)?,
        Op::UpdateMany {
            model,
            filter,
            key,
            set,
            owned, bump,
        } => write::update_many(&mut cx, *model, filter, *key, set, owned, *bump)?,
        Op::Delete { model, filter } => write::delete(&mut cx, *model, filter)?,
        // The text is bound as it is: the PostgreSQL module does not ask here.
        Op::Fixed { .. } => return Err("a fixed statement has its own SQL, so none is made for it".into()),
        Op::Take {
            model,
            fields,
            filter,
            order,
            limit,
            set,
        } => take::take(&mut cx, *model, fields, filter, order, *limit, set)?,
        // PostgreSQL needs no `find`: ON CONFLICT picks the row.
        Op::Upsert {
            model,
            values,
            conflict,
            guard,
            set,
            owned,
            give,
            ..
        } => put::upsert(&mut cx, *model, values, conflict, guard, set, owned, give)?,
    };
    let binds = cx.finish()?;
    Ok(Compiled {
        sql,
        binds,
        columns,
    })
}

/// The reads of `ops` as one statement of PostgreSQL: one row with one
/// `record[]` for each of them, in order. Their values share one numbering. The
/// second answer says how many columns each of them has.
///
/// # Errors
/// An op is not a plain read or a count, or it does not fit the catalog.
pub fn compile_together(catalog: &Catalog, ops: &[Op], dialect: &dyn Dialect) -> Result<(Compiled, Vec<usize>), String> {
    let mut cx = Cx::new(catalog, dialect);
    let mut parts = Vec::with_capacity(ops.len());
    let mut columns = Vec::new();
    let mut widths = Vec::with_capacity(ops.len());
    for (place, op) in ops.iter().enumerate() {
        let (sql, found) = match op {
            Op::Select { model, fields, filter, order, limit, lock: false } => {
                read::select(&mut cx, *model, fields, filter, order, *limit, false)?
            }
            Op::Counts { model, filter, marks } => read::counts(&mut cx, *model, filter, marks)?,
            _ => return Err("only reads and counts go into one statement".into()),
        };
        parts.push(format!("ARRAY(SELECT ROW(\"j{place}\".*) FROM ({sql}) AS \"j{place}\")"));
        // A read whose rows are not used selects a `1`: its records have one field.
        widths.push(found.len().max(1));
        columns.extend(found);
    }
    let binds = cx.finish()?;
    let sql = format!("SELECT {}", parts.join(", "));
    Ok((Compiled { sql, binds, columns }, widths))
}
