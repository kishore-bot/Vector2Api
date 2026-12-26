//! The `db` command of SQLite. `create` makes the missing tables and indexes and
//! never changes a table that exists; it says which existing tables differ from the
//! models. `dev` is the same, and runs before each start of `vector2 dev`. `status`
//! shows the same without changing anything. Migrations are for PostgreSQL only.

use rusqlite::Connection;
use v2_db::backend::CommandError;
use v2_db::driver::Fault;
use v2_db::model::Catalog;

use crate::backend::SqliteSettings;
use crate::driver::SqliteDriver;
use crate::fault;
use crate::settings::Config;
use crate::tx::flatten;

/// Runs one `db` command for an entry. The exit code is 1 when `create` or `dev`
/// finds a table that differs from its model.
pub(crate) async fn run(
    settings: &SqliteSettings,
    entry: &str,
    catalog: &Catalog,
    words: &[String],
) -> Result<(i64, String), CommandError> {
    let make = match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["create"] | ["dev"] => true,
        ["status"] => false,
        [word] if matches!(*word, "generate" | "apply" | "migrate" | "rollback" | "inspect") => {
            return Err(CommandError::shown(
                "migrations are only for PostgreSQL. SQLite takes: vector2 db create, status, dev",
            ));
        }
        _ => {
            return Err(CommandError::shown(
                "usage: vector2 db create | vector2 db status | vector2 db dev",
            ));
        }
    };
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| CommandError::shown(format!("no database entry named \"{entry}\" in the settings")))?;
    let config = Config::parse(entry, pairs, settings.folder()).map_err(CommandError::shown)?;
    // The statements are made here, so a model that cannot be made says what to change.
    let made = if make {
        v2_sql::create(catalog, &v2_sql::Sqlite).map_err(CommandError::shown)?
    } else {
        Vec::new()
    };
    let driver = SqliteDriver::new(&config);
    let lease = driver.writer().lease().await.map_err(shown)?;
    let worker = lease.worker().clone();
    let catalog = catalog.clone();
    let answer = worker.call(move |conn| report(&conn.db, &catalog, make, &made)).await;
    flatten(answer).map_err(shown)
}

/// What the database has, and (with `make`) the creation of what is missing.
fn report(db: &Connection, catalog: &Catalog, make: bool, made: &[v2_sql::Made]) -> Result<(i64, String), Fault> {
    let mut lines = Vec::new();
    let mut differs = false;
    for model in &catalog.models {
        let existing = existing_columns(db, &model.table).map_err(|error| fault::plain(&error))?;
        if existing.is_empty() {
            lines.push(format!("{}: missing", model.table));
            continue;
        }
        let wanted: Vec<&str> = model.fields.iter().map(|field| &*field.name).collect();
        let missing: Vec<&str> = wanted.iter().copied().filter(|name| !existing.iter().any(|c| c == name)).collect();
        let extra: Vec<&str> = existing.iter().map(String::as_str).filter(|name| !wanted.contains(name)).collect();
        if missing.is_empty() && extra.is_empty() {
            lines.push(format!("{}: ok", model.table));
        } else {
            differs = true;
            lines.push(format!(
                "{}: differs from the model: missing {}; not in the model {}",
                model.table,
                list_of(&missing),
                list_of(&extra)
            ));
        }
    }
    if catalog.models.is_empty() {
        lines.push("no model is used by an @db function: nothing to check".into());
    }
    if make {
        db.execute_batch("BEGIN IMMEDIATE").map_err(|error| fault::plain(&error))?;
        for statement in made {
            if let Err(error) = db.execute_batch(&statement.sql) {
                let _ = db.execute_batch("ROLLBACK");
                return Err(fault::plain(&error));
            }
        }
        db.execute_batch("COMMIT").map_err(|error| fault::plain(&error))?;
        lines.push("created the missing tables and indexes; existing tables were not changed".into());
    }
    if differs && make {
        lines.push("a table differs: change the database by hand, or move the file away and run create again".into());
    }
    let code = i64::from(differs && make);
    Ok((code, lines.join("\n") + "\n"))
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
