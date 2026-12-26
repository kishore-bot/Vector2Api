//! The `db` command of SQLite. `create` makes the missing tables and indexes and
//! never changes a table that exists; it says which existing tables differ from the
//! models. `dev` is the same, and runs before each start of `vector2 dev`; `migrate`
//! (`vector2 migrate`) is the same and also says what was not looked at. `status`
//! changes nothing, and `start` looks before `vector2 run`. Migration files are for
//! PostgreSQL only.

mod words;

use rusqlite::Connection;
use v2_db::backend::CommandError;
use v2_db::driver::Fault;
use v2_db::model::Catalog;

use crate::backend::SqliteSettings;
use crate::driver::SqliteDriver;
use crate::fault;
use crate::settings::Config;
use words::{Looked, Word};
use crate::tx::flatten;

/// Runs one `db` command for an entry. The exit codes are in `words`.
pub(crate) async fn run(
    settings: &SqliteSettings,
    entry: &str,
    catalog: &Catalog,
    words: &[String],
) -> Result<(i64, String), CommandError> {
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| CommandError::shown(format!("no database entry named \"{entry}\" in the settings")))?;
    let word = words::read(words, pairs).map_err(CommandError::shown)?;
    let database = if entry.is_empty() { "db" } else { entry };
    if word == Word::Skip {
        return Ok(words::answer(word, &Looked::default(), database));
    }
    let config = Config::parse(entry, pairs, settings.folder()).map_err(CommandError::shown)?;
    // The statements are made here, so a model that cannot be made says what to change.
    let made = if word.makes() {
        v2_sql::create(catalog, &v2_sql::Sqlite).map_err(CommandError::shown)?
    } else {
        Vec::new()
    };
    let driver = SqliteDriver::new(&config);
    let lease = match driver.writer().lease().await {
        Ok(lease) => lease,
        // As for a database that is down at a start: the app starts, and says so.
        Err(_) if word == Word::Check => {
            return Ok((4, "warning: the database cannot be opened, so it was not checked".into()));
        }
        Err(fault) => return Err(shown(fault)),
    };
    let worker = lease.worker().clone();
    let catalog = catalog.clone();
    let answer = worker.call(move |conn| Ok(report(&conn.db, &catalog, word, &made))).await;
    let looked = flatten(answer).map_err(shown)??;
    Ok(words::answer(word, &looked, database))
}

/// What the database has, and (for a word that makes) the creation of what is missing.
fn report(
    db: &Connection,
    catalog: &Catalog,
    word: Word,
    made: &[v2_sql::Made],
) -> Result<Looked, CommandError> {
    let fault = |error: rusqlite::Error| shown(fault::plain(&error));
    let mut looked = Looked::default();
    for model in &catalog.models {
        let existing = existing_columns(db, &model.table).map_err(fault)?;
        if existing.is_empty() {
            looked.lines.push(format!("{}: missing", model.table));
            looked.missing_tables.push(model.table.to_string());
            continue;
        }
        let wanted: Vec<&str> = model.fields.iter().map(|field| &*field.name).collect();
        let missing: Vec<&str> = wanted.iter().copied().filter(|name| !existing.iter().any(|c| c == name)).collect();
        let extra: Vec<&str> = existing.iter().map(String::as_str).filter(|name| !wanted.contains(name)).collect();
        if missing.is_empty() && extra.is_empty() {
            looked.lines.push(format!("{}: ok", model.table));
        } else {
            looked.differing.push(model.table.to_string());
            looked.missing_columns.extend(missing.iter().map(|name| format!("{}.{name}", model.table)));
            looked.lines.push(format!(
                "{}: differs from the model: missing {}; not in the model {}",
                model.table,
                list_of(&missing),
                list_of(&extra)
            ));
        }
    }
    if catalog.models.is_empty() {
        looked.lines.push("no model is used by an @db function: nothing to check".into());
    }
    if word.makes() {
        db.execute_batch("BEGIN IMMEDIATE").map_err(fault)?;
        for statement in made {
            if let Err(error) = db.execute_batch(&statement.sql) {
                let _ = db.execute_batch("ROLLBACK");
                // An index may need a column that its table lacks: the lines say so.
                let mut failed = fault(error);
                failed.shown = format!("{}\nnothing was made: {}", looked.lines.join("\n"), failed.shown);
                return Err(failed);
            }
        }
        db.execute_batch("COMMIT").map_err(fault)?;
    }
    Ok(looked)
}

/// The columns of a table, in order. Empty when the table does not exist.
fn existing_columns(db: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let quoted = format!("\"{}\"", table.replace('"', "\"\""));
    let mut statement = db.prepare(&format!("PRAGMA table_info({quoted})"))?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(names)
}

fn list_of(names: &[&str]) -> String {
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

/// The text of a fault for the client. The database text goes to the log only.
fn shown(fault: Fault) -> CommandError {
    match fault {
        Fault::Contended(text) => CommandError { shown: "the database is busy; try again".into(), detail: Some(text) },
        Fault::Unavailable(text) => CommandError {
            shown: "no database connection; check the file and its folder".into(),
            detail: Some(text),
        },
        other => CommandError {
            shown: "the database refused the command; the log has the reason".into(),
            detail: Some(format!("{other:?}")),
        },
    }
}
