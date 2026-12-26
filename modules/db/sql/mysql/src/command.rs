//! The `db` command of MySQL and MariaDB. `vector2 migrate`, `vector2 dev`, the
//! look before `vector2 run` and the words of `vector2 db` are the migrations of
//! `v2-migrate`; `create` makes the missing tables of a database that has no
//! migrations yet. It uses one connection of its own, not the pool, so the lock of
//! a migration stays on it.

mod create;
mod login;
mod sql;

use std::path::PathBuf;
use std::time::Duration;

use tokio::time::timeout;
use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_migrate::{Action, CommandCall, Error, Options, WARNS};

use crate::backend::MySqlSettings;
use crate::conn::Conn;
use crate::fault::from_error;
use crate::opts::options;
use crate::settings::Settings;

use sql::CommandSql;

pub(crate) use login::KEYS;

/// An index on a large table may take long; one statement may run this long.
const COMMAND_STATEMENT: Duration = Duration::from_secs(60 * 60);
/// The command may wait longer for the server than a request does.
const CONNECT: Duration = Duration::from_secs(10);
const UNREACHED: &str = "MySQL cannot be reached. Check host, port, name, user, password and TLS";

/// Runs one `db` command for an entry, with the revision files of the app folder.
pub(crate) async fn run(
    settings: &MySqlSettings,
    entry: &str,
    catalog: &Catalog,
    folder: &str,
    words: Vec<String>,
    flavor: &str,
) -> Result<(i64, String), CommandError> {
    let creates = words.len() == 1 && words[0] == "create";
    if !creates && let Some(help) = v2_migrate::precheck(&words).map_err(shown)? {
        return Ok((0, help.into()));
    }
    let missing = || CommandError::shown(format!("no database entry named \"{entry}\" in the settings"));
    let pairs = settings.pairs(entry).ok_or_else(missing)?;
    let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
    let options = Options::read(&here, pairs).map_err(shown)?;
    let parsed = if creates { None } else { Some(v2_migrate::parse_words(&words).map_err(shown)?) };
    if let Some(parsed) = &parsed
        && let Some(answer) = v2_migrate::quiet_start(parsed, flavor, &options)
    {
        return Ok(answer);
    }
    let applies = options.at_start || parsed.as_ref().is_some_and(|parsed| parsed.apply);
    let looks_only = parsed.as_ref().is_some_and(|parsed| parsed.action == Action::Start && !applies);
    let changes = parsed.as_ref().is_none_or(|parsed| {
        !(parsed.plan || matches!(parsed.action, Action::Status | Action::Inspect) || looks_only)
    });
    let mut server = settings.entry(entry).ok_or_else(missing)?.map_err(CommandError::shown)?;
    login::apply(&mut server, entry, pairs, changes, flavor).map_err(CommandError::shown)?;
    let conn = match connect(&server).await {
        Ok(conn) => conn,
        // As for a database that is down at a start: the app starts, and says so.
        Err(_) if looks_only => {
            return Ok((WARNS, "warning: the database cannot be reached, so it was not checked".into()));
        }
        Err(error) => return Err(error),
    };
    let mut sql = CommandSql::new(conn);
    let searched = catalog.models.iter().any(|model| model.fields.iter().any(|field| field.searchable));
    let answer = match prepare(&mut sql, &options, changes && searched).await {
        Err(error) => Err(error),
        Ok(note) if creates => create::run(&mut sql, catalog).await.map(|(code, text)| (code, note + &text)),
        Ok(note) => {
            let call = CommandCall {
                folder: PathBuf::from(folder),
                entry: entry.to_owned(),
                words,
                flavor: flavor.to_owned(),
            };
            v2_migrate::run_command(&mut sql, &v2_sql::MySql, catalog, call, &options)
                .await
                .map(|(code, text)| (code, note + &text))
                .map_err(shown)
        }
    };
    sql.close().await;
    answer
}

async fn connect(settings: &Settings) -> Result<Conn, CommandError> {
    let opts = options(settings).map_err(CommandError::shown)?;
    let wait = settings.wait.max(CONNECT);
    let failed = |detail: String| CommandError { shown: UNREACHED.into(), detail: Some(detail) };
    match timeout(wait, mysql_async::Conn::new(opts.clone())).await {
        Ok(Ok(inner)) => Ok(Conn::new(inner, opts, COMMAND_STATEMENT)),
        Ok(Err(error)) => Err(failed(format!("{:?}", from_error(&error)))),
        Err(_) => Err(failed("no connection in time".into())),
    }
}

/// The session of the command: a short wait for the lock of a table, as
/// `lock_timeout` of PostgreSQL, so a waiting `ALTER` never holds up the traffic
/// behind it for long. Gives a line to show first, or nothing.
async fn prepare(sql: &mut CommandSql, options: &Options, searches: bool) -> Result<String, CommandError> {
    use v2_migrate::Sql as _;

    let seconds = options.lock_timeout.as_secs().max(1);
    sql.rows(&format!("SET SESSION lock_wait_timeout = {seconds}"), &[])
        .await
        .map_err(|detail| shown(Error::Database(detail)))?;
    // A search must find words such as "the". The list of skipped words is fixed when
    // a full-text index is made, and MariaDB has the switch only for all.
    if searches && sql.rows("SET SESSION innodb_ft_enable_stopword = 0", &[]).await.is_err() {
        return Ok("search skips common words on this server: set innodb_ft_enable_stopword=OFF in its \
                   configuration before the full-text index is made\n"
            .into());
    }
    Ok(String::new())
}

/// The database text is for the log only; the shown text never has it.
fn shown(error: Error) -> CommandError {
    match error {
        Error::Database(detail) => CommandError {
            shown: "the database refused a statement. What ran before it stays, and the next vector2 migrate \
                    goes on from there. The log has the reason"
                .into(),
            detail: Some(detail),
        },
        Error::Locked => CommandError {
            shown: "a table stayed locked by other transactions. The statements before this one stay: end the \
                    long transaction, or raise migrate_lock_timeout in [db], then run vector2 migrate again"
                .into(),
            detail: None,
        },
        other => CommandError { shown: other.to_string(), detail: None },
    }
}
