//! The `db` command of MySQL and MariaDB. `create` makes the missing tables with
//! their indexes and never changes a table that exists; it says which existing
//! tables differ from the models. `dev` is the same, and runs before each start of
//! `vector2 dev`; `migrate` (`vector2 migrate`) is the same and also says what was
//! not looked at. `status` changes nothing, and `start` looks before `vector2 run`.
//! Migration files are for PostgreSQL only. It uses one connection of its own, not
//! the pool.

mod words;

use std::time::Duration;

use mysql_async::Value;
use tokio::time::timeout;
use v2_db::backend::CommandError;
use v2_db::driver::Fault;
use v2_db::model::Catalog;
use v2_sql::Made;

use crate::backend::MySqlSettings;
use crate::conn::Conn;
use crate::fault::from_error;
use crate::opts::options;
use crate::settings::Settings;
use words::{Looked, Word};

/// An index on a large table may take long; one statement may run this long.
const COMMAND_STATEMENT: Duration = Duration::from_secs(60 * 60);
/// The command may wait longer for the server than a request does.
const CONNECT: Duration = Duration::from_secs(10);

/// Runs one `db` command for an entry. The exit codes are in `words`.
pub(crate) async fn run(
    settings: &MySqlSettings,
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
    let parsed = settings
        .entry(entry)
        .ok_or_else(|| CommandError::shown(format!("no database entry named \"{entry}\" in the settings")))?
        .map_err(CommandError::shown)?;
    // The statements are made first, so a model that cannot be made says what to change.
    let made = if word.makes() {
        v2_sql::create(catalog, &v2_sql::MySql).map_err(CommandError::shown)?
    } else {
        Vec::new()
    };
    let mut conn = match connect(&parsed).await {
        Ok(conn) => conn,
        // As for a database that is down at a start: the app starts, and says so.
        Err(_) if word == Word::Check => {
            return Ok((4, "warning: the database cannot be reached, so it was not checked".into()));
        }
        Err(error) => return Err(error),
    };
    let looked = report(&mut conn, catalog, word, &made).await;
    conn.close().await;
    Ok(words::answer(word, &looked?, database))
}

async fn connect(settings: &Settings) -> Result<Conn, CommandError> {
    const UNREACHED: &str = "MySQL cannot be reached. Check host, port, name, user, password and TLS";
    let opts = options(settings).map_err(CommandError::shown)?;
    let wait = settings.wait.max(CONNECT);
    let failed = |detail: String| CommandError { shown: UNREACHED.into(), detail: Some(detail) };
    match timeout(wait, mysql_async::Conn::new(opts.clone())).await {
        Ok(Ok(inner)) => Ok(Conn::new(inner, opts, COMMAND_STATEMENT)),
        Ok(Err(error)) => Err(failed(format!("{:?}", from_error(&error)))),
        Err(_) => Err(failed("no connection in time".into())),
    }
}

/// What the database has, and (for a word that makes) the creation of what is missing.
async fn report(
    conn: &mut Conn,
    catalog: &Catalog,
    word: Word,
    made: &[Made],
) -> Result<Looked, CommandError> {
    let mut looked = Looked::default();
    for model in &catalog.models {
        let existing = existing_columns(conn, &model.table).await.map_err(shown)?;
        if existing.is_empty() {
            looked.lines.push(format!("{}: missing", model.table));
            looked.missing_tables.push(model.table.to_string());
            continue;
        }
        let wanted: Vec<&str> = model.fields.iter().map(|field| &*field.name).collect();
        let has = |name: &str| existing.iter().any(|c| c.eq_ignore_ascii_case(name));
        let missing: Vec<&str> = wanted.iter().copied().filter(|name| !has(name)).collect();
        let extra: Vec<&str> = existing
            .iter()
            .map(String::as_str)
            .filter(|name| !wanted.iter().any(|w| w.eq_ignore_ascii_case(name)))
            .collect();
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
        // A search must find words such as "the". The list of skipped words is fixed
        // when a full-text index is made, and MariaDB has the switch only for all.
        let searched = catalog.models.iter().any(|m| m.fields.iter().any(|f| f.searchable));
        if searched && conn.batch("SET SESSION innodb_ft_enable_stopword = 0").await.is_err() {
            looked.lines.push(
                "search skips common words on this server: set innodb_ft_enable_stopword=OFF in its \
                 configuration before the full-text index is made"
                    .into(),
            );
        }
        for statement in made {
            conn.batch(&statement.sql).await.map_err(|fault| {
                let mut error = shown(fault);
                error.shown = format!(
                    "{}\ncreate stopped at {}; MySQL keeps what was made before it. The log has the reason",
                    looked.lines.join("\n"),
                    statement.name
                );
                error
            })?;
        }
    }
    Ok(looked)
}

/// The columns of a table of this database, in order. Empty when it does not exist.
async fn existing_columns(conn: &mut Conn, table: &str) -> Result<Vec<String>, Fault> {
    let answer = conn
        .exec(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_schema = DATABASE() AND table_name = ? ORDER BY ordinal_position",
            vec![Value::Bytes(table.as_bytes().to_vec())],
        )
        .await?;
    answer
        .rows
        .iter()
        .map(|row| match row.as_ref(0) {
            Some(Value::Bytes(name)) => Ok(String::from_utf8_lossy(name).into_owned()),
            _ => Err(Fault::Broken("a column name is not text".into())),
        })
        .collect()
}

fn list_of(names: &[&str]) -> String {
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

/// The text of a fault for the client. The database text goes to the log only.
fn shown(fault: Fault) -> CommandError {
    let shown = match &fault {
        Fault::Unavailable(_) => "no database connection; check that the server runs",
        Fault::TooSlow => "a statement of the command took too long",
        _ => "the database refused the command; the log has the reason",
    };
    CommandError { shown: shown.into(), detail: Some(format!("{fault:?}")) }
}
