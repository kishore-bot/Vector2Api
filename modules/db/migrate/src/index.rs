//! An index on a table that exists is built `CONCURRENTLY`, outside a transaction.
//!
//! How a revision with such an index is recorded: its other steps, the history row
//! and one row per index in `vector2_open_indexes` are committed together. Then each
//! index is built and its row removed. So after a break at any point, the next run
//! sees what is open: a complete index only needs its row removed, a half made one
//! (PostgreSQL keeps it as invalid) is dropped and made again, a missing one is made.
//! Until then the database counts as behind.

use v2_sql::Dialect;

use crate::ddl::table_ref;
use crate::error::Error;
use crate::history::Revision;
use crate::introspect;
use crate::postgres as pg;
use crate::snapshot::same_text;
use crate::sql::Sql;
use crate::state::{Open, exec, yes};

/// Builds every open index, in order. The caller holds the migration lock.
///
/// # Errors
/// The database fails, or an index is there with another definition.
pub(crate) async fn finish<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    open: &[Open],
) -> Result<(), Error> {
    for one in open {
        build(sql, d, revisions, one).await?;
    }
    Ok(())
}

async fn build<S: Sql>(sql: &mut S, d: &dyn Dialect, revisions: &[Revision], open: &Open) -> Result<(), Error> {
    let (table, name) = (&open.index.table, &open.index.name);
    let expected = (open.version as usize)
        .checked_sub(1)
        .and_then(|at| revisions.get(at))
        .and_then(|revision| revision.body.schema.get(table))
        .and_then(|spec| spec.indexes.get(name))
        .filter(|text| crate::ddl::is_index_text(text))
        .ok_or_else(|| {
            Error::History(format!(
                "the index {name} of revision {} is still to be built, but the files do not have it: \
                 restore the migration files",
                open.version
            ))
        })?;
    exec(sql, pg::NO_LOCK_TIMEOUT, &[]).await?;
    let state = exec(sql, pg::INDEX_VALID, std::slice::from_ref(name)).await?;
    let valid = yes(&state);
    if !state.is_empty() && !valid {
        let drop = format!("DROP INDEX CONCURRENTLY IF EXISTS public.{}", d.quote(name));
        exec(sql, &drop, &[]).await?;
    }
    if !valid {
        let create = format!(
            "CREATE INDEX CONCURRENTLY {} ON {}{expected}",
            d.quote(name),
            table_ref(d, table)
        );
        exec(sql, &create, &[]).await?;
    }
    let live = introspect::read(sql, &[table.clone()].into()).await?;
    let found = live.get(table).and_then(|spec| spec.indexes.get(name));
    if !found.is_some_and(|text| same_text(text, expected)) {
        return Err(Error::Drift(format!(
            "schema drift: the index {name} on {table} is not the one of the migration. Drop it, then run it again"
        )));
    }
    exec(sql, pg::DELETE_OPEN, std::slice::from_ref(name)).await?;
    Ok(())
}
