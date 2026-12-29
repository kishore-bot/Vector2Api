//! `vector2 db create`: the missing tables and indexes, for a database without
//! migration files. An existing table is never changed here.

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_migrate::{Database, Sql};

use super::shown;

const WITH_HISTORY: &str = "this database has migrations: create would change it behind their back. \
    Use vector2 migrate";

pub(super) async fn run<S: Sql>(sql: &mut S, catalog: &Catalog) -> Result<(i64, String), CommandError> {
    let made = v2_sql::create(catalog, &v2_sql::Sqlite).map_err(CommandError::shown)?;
    if !v2_sql::Sqlite.history(sql).await.map_err(shown)?.is_empty() {
        return Err(CommandError::shown(WITH_HISTORY));
    }
    let failed = |detail: String| CommandError {
        shown: "the database refused the command; nothing was made. The log has the reason".into(),
        detail: Some(detail),
    };
    sql.rows("BEGIN IMMEDIATE", &[]).await.map_err(failed)?;
    for statement in &made {
        if let Err(detail) = sql.rows(&statement.sql, &[]).await {
            let _ = sql.rows("ROLLBACK", &[]).await;
            return Err(failed(detail));
        }
    }
    sql.rows("COMMIT", &[]).await.map_err(failed)?;
    Ok((
        0,
        "created the missing tables and indexes; existing tables were not changed \
         (vector2 db status shows how they differ)\n"
            .into(),
    ))
}
