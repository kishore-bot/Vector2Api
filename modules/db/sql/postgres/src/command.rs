//! The `db` command on PostgreSQL: one connection that is opened for the command
//! and closed after it. It is outside the pool, so the idle and transaction limits
//! of the pool do not apply, and a migration may run longer than one statement
//! limit of a request: the statement limit is `COMMAND_STATEMENT`.

mod login;
mod scratch;
mod sql;

use std::time::Duration;

use v2_db::fixed::DdlStep;
use v2_db::model::Catalog;
use v2_migrate::{Action, CommandCall, Error, Options, WARNS};

use crate::backend::PostgresSettings;
use crate::connector::Connector;
use crate::rls;
use crate::settings::Settings;

pub use login::KEYS;
pub(crate) use scratch::{applied, test_database};
pub use sql::CommandSql;

/// A migration may take minutes; one statement may run this long.
pub const COMMAND_STATEMENT: Duration = Duration::from_secs(60 * 60);

/// Runs one `db` command against the entry `entry` of the settings, with the
/// schema steps that the loaded modules bring (`ddl`). Opens the
/// connection, runs the command and closes the connection, also on an error.
///
/// # Errors
/// The entry is wrong, the server cannot be reached, or the command refuses. The
/// database text of a failure is in `Error::Database`: it is for the log only.
pub async fn run_command(
    settings: &PostgresSettings,
    entry: &str,
    catalog: &Catalog,
    ddl: &[DdlStep],
    mut call: CommandCall,
) -> Result<(i64, String), Error> {
    // The word of the test client, which only a database of a test takes.
    let _fresh = match call.words.as_slice() {
        [word] if word == "create" => {
            let fresh = scratch::Fresh::new(entry).map_err(|why| Error::Usage(why.message().to_owned()))?;
            call.folder = fresh.folder().to_path_buf();
            call.words = vec!["migrate".into()];
            call.flavor = "dev".into();
            Some(fresh)
        }
        _ => None,
    };
    if let Some(help) = v2_migrate::precheck(&call.words)? {
        return Ok((0, help.into()));
    }
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| Error::Usage(format!("no database entry named \"{entry}\" in the settings")))?;
    let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
    let runtime = Settings::parse(entry, pairs).map_err(Error::Usage)?;
    let mut options = Options::read(&here, pairs)?;
    if runtime.row_security {
        options.check = true;
    }
    let words = v2_migrate::parse_words(&call.words)?;
    if !runtime.row_security && let Some(answer) = v2_migrate::quiet_start(&words, &call.flavor, &options) {
        return Ok(answer);
    }
    let applies = words.apply || options.at_start;
    let reads = matches!(words.action, Action::Status | Action::Inspect)
        || words.plan
        || (words.action == Action::Start && !applies);
    let (mut parsed, grant_to) = login::settings(entry, pairs, !reads, &call.flavor)?;
    options.grant_to = grant_to;
    options.module_steps = ddl.to_vec();
    options.steps_without_yes = call.flavor == "dev";
    parsed.statement = COMMAND_STATEMENT;
    let connector = Connector::migration(&parsed).map_err(Error::Usage)?;
    let conn = match connector.connect().await {
        Ok(conn) => conn,
        // As for a database that is down at a start: the app starts, and says so.
        Err(_) if words.action == Action::Start && !applies && !runtime.row_security => {
            return Ok((
                WARNS,
                "warning: the database cannot be reached, so its schema was not checked. \
                 Check that it runs, and host, port, user and password"
                    .into(),
            ));
        }
        Err(detail) => return Err(Error::Database(detail)),
    };
    let mut sql = CommandSql::new(conn);
    let result = v2_migrate::run_command(&mut sql, &v2_sql::Postgres, catalog, call, &options).await;
    sql.stop().await;
    if runtime.row_security
        && words.action == Action::Start
        && result.as_ref().is_ok_and(|(exit, _)| matches!(*exit, v2_migrate::DONE | v2_migrate::WARNS))
    {
        rls::verify_start(&runtime, catalog, ddl).await?;
    }
    result
}
