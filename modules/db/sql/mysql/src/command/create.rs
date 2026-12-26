//! `vector2 db create`: the missing tables with their indexes, for a database
//! without migration files. An existing table is never changed here.

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_migrate::{Database, Sql};

use super::shown;

const WITH_HISTORY: &str = "this database has migrations: create would change it behind their back. \
    Use vector2 migrate";

pub(super) async fn run<S: Sql>(sql: &mut S, catalog: &Catalog) -> Result<(i64, String), CommandError> {
    let made = v2_sql::create(catalog, &v2_sql::MySql).map_err(CommandError::shown)?;
    if !v2_sql::MySql.history(sql).await.map_err(shown)?.is_empty() {
        return Err(CommandError::shown(WITH_HISTORY));
    }
    for statement in &made {
        sql.rows(&statement.sql, &[]).await.map_err(|detail| CommandError {
            shown: format!(
                "create stopped at {}; MySQL keeps what was made before it. The log has the reason",
                statement.name
            ),
            detail: Some(detail),
        })?;
    }
    Ok((
        0,
        "created the missing tables and indexes; existing tables were not changed \
         (vector2 db status shows how they differ)\n"
            .into(),
    ))
}
