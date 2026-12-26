//! The `db` command of SQLite. `vector2 migrate`, `vector2 dev`, the look before
//! `vector2 run` and the words of `vector2 db` are the migrations of `v2-migrate`;
//! `create` makes the missing tables of a database that has no migrations yet. A
//! memory database is made new at each start, so nothing is migrated there.

mod create;
mod sql;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use v2_db::backend::CommandError;
use v2_db::driver::Fault;
use v2_db::model::Catalog;
use v2_migrate::{Action, CommandCall, Error, Options, WARNS};

use crate::backend::SqliteSettings;
use crate::driver::SqliteDriver;
use crate::settings::{Config, Target};

use sql::CommandSql;

const MEMORY: &str = "the database is :memory:, made new at each start: nothing to migrate";

/// Runs one `db` command for an entry, with the revision files of the app folder.
pub(crate) async fn run(
    settings: &SqliteSettings,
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
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| CommandError::shown(format!("no database entry named \"{entry}\" in the settings")))?;
    let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
    let options = Options::read(&here, pairs).map_err(shown)?;
    // `create` is not a word of the migrations: it looks at no history but its own.
    let parsed = if creates { None } else { Some(v2_migrate::parse_words(&words).map_err(shown)?) };
    if let Some(parsed) = &parsed
        && let Some(answer) = v2_migrate::quiet_start(parsed, flavor, &options)
    {
        return Ok(answer);
    }
    let config = Config::parse(entry, pairs, settings.folder()).map_err(CommandError::shown)?;
    let action = parsed.as_ref().map(|parsed| parsed.action);
    if config.target == Target::Memory {
        let said = !matches!(action, Some(Action::Start | Action::Dev));
        return Ok((0, if said { MEMORY.into() } else { String::new() }));
    }
    let looks_only = action == Some(Action::Start)
        && !(options.at_start || parsed.as_ref().is_some_and(|parsed| parsed.apply));
    let driver = SqliteDriver::new(&config);
    let lease = match driver.writer().lease().await {
        Ok(lease) => lease,
        // As for a database that is down at a start: the app starts, and says so.
        Err(_) if looks_only => {
            return Ok((WARNS, "warning: the database cannot be opened, so it was not checked".into()));
        }
        Err(fault) => return Err(unopened(fault)),
    };
    let mut sql = CommandSql::new(lease.worker().clone());
    if creates {
        return create::run(&mut sql, catalog).await;
    }
    let call = CommandCall {
        folder: PathBuf::from(folder),
        entry: entry.to_owned(),
        words,
        flavor: flavor.to_owned(),
    };
    v2_migrate::run_command(&mut sql, &v2_sql::Sqlite, catalog, call, &options).await.map_err(shown)
}

/// The database text is for the log only; the shown text never has it.
fn shown(error: Error) -> CommandError {
    match error {
        Error::Database(detail) => CommandError {
            shown: "the database refused a statement; nothing of this run was kept. The log has the reason".into(),
            detail: Some(detail),
        },
        other => CommandError { shown: other.to_string(), detail: None },
    }
}

fn unopened(fault: Fault) -> CommandError {
    CommandError {
        shown: "no database connection; check the file and its folder".into(),
        detail: Some(format!("{fault:?}")),
    }
}
