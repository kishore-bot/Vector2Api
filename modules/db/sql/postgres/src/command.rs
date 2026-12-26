//! The `db` command on PostgreSQL: one connection that is opened for the command
//! and closed after it. It is outside the pool, so the idle and transaction limits
//! of the pool do not apply, and a migration may run longer than one statement
//! limit of a request: the statement limit is `COMMAND_STATEMENT`.

use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::Rows;
use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Error, Sql};

use crate::backend::PostgresSettings;
use crate::conn::Conn;
use crate::connector::Connector;
use crate::settings::Settings;

/// A migration may take minutes; one statement may run this long.
pub const COMMAND_STATEMENT: Duration = Duration::from_secs(60 * 60);

/// A plain connection for the command. It runs SQL text with text values and gives
/// every cell back as text. The migration opens its own transaction.
pub struct CommandSql {
    conn: Conn,
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let values: Vec<Datum> = args.iter().map(|a| Datum::Text(a.as_str().into())).collect();
        let answer = self.conn.run(sql, &values).await.map_err(|fault| format!("{fault:?}"))?;
        let mut out = Vec::with_capacity(answer.len());
        for row in 0..answer.len() {
            let mut cells = Vec::with_capacity(answer.width());
            for column in 0..answer.width() {
                let text = match answer.get(row, column).map_err(|f| format!("{f:?}"))? {
                    Datum::Null => String::new(),
                    Datum::Bool(flag) => flag.to_string(),
                    Datum::Int(n) => n.to_string(),
                    Datum::Float(x) => x.to_string(),
                    Datum::Text(text) => text.to_string(),
                    Datum::Time(_) | Datum::Bytes(_) | Datum::List(_) => {
                        return Err("the migration reads only text, numbers and bools".into());
                    }
                };
                cells.push(text);
            }
            out.push(cells);
        }
        Ok(out)
    }
}

/// Runs one `db` command against the entry `entry` of the settings. Opens the
/// connection, runs the command and closes the connection, also on an error.
///
/// # Errors
/// The entry is wrong, the server cannot be reached, or the command refuses. The
/// database text of a failure is in `Error::Database`: it is for the log only.
pub async fn run_command(
    settings: &PostgresSettings,
    entry: &str,
    catalog: &Catalog,
    call: CommandCall,
) -> Result<(i64, String), Error> {
    if let Some(help) = v2_migrate::precheck(&call.words)? {
        return Ok((0, help.into()));
    }
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| Error::Usage(format!("no database entry named \"{entry}\" in the settings")))?;
    let mut parsed = Settings::parse(entry, pairs).map_err(Error::Usage)?;
    parsed.statement = COMMAND_STATEMENT;
    let connector = Connector::new(&parsed, false).map_err(Error::Usage)?;
    let conn = connector.connect().await.map_err(Error::Database)?;
    let mut sql = CommandSql { conn };
    let result = v2_migrate::run_command(&mut sql, &v2_sql::Postgres, catalog, call).await;
    sql.conn.stop().await;
    result
}
