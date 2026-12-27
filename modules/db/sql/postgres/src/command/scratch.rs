//! A database for one test (`db.test_database/1`): made beside the one of the
//! entry, used in its place while the test runs, and dropped after it. Only the
//! test client reaches this, through the module `testing`.
//!
//! A database is dropped only when this process made it, or when it has the mark
//! of a test, is older than a day and nobody is connected to it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio_postgres::error::SqlState;
use v2_sdk::Error;

use super::login;
use crate::conn::Conn;
use crate::connector::Connector;
use crate::settings::Settings;

/// Between the name of the entry and the part that makes a name new.
const PART: &str = "_v2t_";
/// The comment on a database of a test, followed by the time it was made.
const MARK: &str = "vector2 test ";
/// The longest name that PostgreSQL keeps whole.
const LONGEST: usize = 63;
/// After this a database with the mark is a leftover of a run that was killed.
const LEFT_OVER: u64 = 24 * 3600;
/// The longest a statement of this file may run.
const LIMIT: Duration = Duration::from_secs(60);

type Pairs = Vec<(String, String)>;

/// A database that this process made.
struct Made {
    entry: String,
    base: String,
    name: String,
}

/// Outlives the instances of the module: the app is opened again with the new
/// database, and once more to drop it.
static MADE: Mutex<Vec<Made>> = Mutex::new(Vec::new());

fn made() -> MutexGuard<'static, Vec<Made>> {
    MADE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn value<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs.iter().find(|(name, _)| name == key).map_or("", |(_, value)| value)
}

/// The tables of a database of a test are those of the models as they are now:
/// `migrate` as in `dev`, with its files in a folder that goes with this value, so
/// the files of the app are neither run nor changed.
pub(crate) struct Fresh(PathBuf);

impl Fresh {
    /// # Errors
    /// The entry has no database of this test, or no folder can be made.
    pub(crate) fn new(entry: &str) -> Result<Self, Error> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        if !v2_sdk::test::on() || !made().iter().any(|one| one.entry == entry) {
            return Err(refused("create works only on the database of a test"));
        }
        let number = NEXT.fetch_add(1, Relaxed);
        let folder = std::env::temp_dir().join(format!("v2-test-tables-{}-{number}", std::process::id()));
        // Never a folder that was there: nobody else's files are read as migrations.
        std::fs::create_dir(&folder).map_err(|why| refused(format!("no folder for the tables of the test: {why}")))?;
        Ok(Self(folder))
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.0
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The pairs of an entry as this run of a test uses them: the name of its own
/// database, and no copies to read from, which do not have it.
pub(crate) fn applied(entry: &str, mut pairs: Pairs) -> Pairs {
    if !v2_sdk::test::on() {
        return pairs;
    }
    let base = value(&pairs, "name").to_owned();
    let found = made().iter().find(|one| one.entry == entry && one.base == base).map(|one| one.name.clone());
    if let Some(name) = found {
        pairs.retain(|(key, _)| key != "replicas" && key != "name");
        pairs.push(("name".into(), name));
    }
    pairs
}

/// The name of a test database of `base`: letters, digits, `_` and `-`, so it can
/// stand in quotes.
fn right_name(base: &str, name: &str) -> bool {
    let Some((stem, own)) = name.split_once(PART) else { return false };
    // The test client writes every other sign of the name as `_`.
    let plain = |one: char| if one.is_ascii_alphanumeric() || one == '-' { one } else { '_' };
    let base: String = base.chars().map(plain).collect();
    name.len() <= LONGEST
        && !stem.is_empty()
        && base.starts_with(stem)
        && !own.is_empty()
        && name.chars().all(|one| one.is_ascii_alphanumeric() || one == '_' || one == '-')
}

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_FORBIDDEN", message)
}

/// A connection outside the database of the entry: `postgres`, or the entry's own
/// where the server has none or does not let this user in.
async fn connect(settings: &Settings) -> Result<Conn, Error> {
    let mut last = String::new();
    for database in ["postgres", settings.database.as_str()] {
        let mut other = settings.clone();
        database.clone_into(&mut other.database);
        other.statement = LIMIT;
        let connector = Connector::migration(&other).map_err(refused)?;
        match connector.connect().await {
            Ok(conn) => return Ok(conn),
            Err(why) => last = why,
        }
    }
    Err(refused(format!(
        "a fresh test database needs the server, and {}:{} did not answer: {last}",
        settings.host, settings.port
    )))
}

fn said(error: &tokio_postgres::Error) -> String {
    error.as_db_error().map_or_else(|| error.to_string(), |db| db.message().to_owned())
}

/// Removes what a killed run left behind. A database in use stays, and so does
/// every one that cannot be dropped.
async fn sweep(conn: &Conn, now: u64) {
    let found = "SELECT datname::text, shobj_description(oid, 'pg_database') FROM pg_database d \
        WHERE strpos(datname, '_v2t_') > 0 \
        AND NOT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.datid = d.oid)";
    let Ok(rows) = conn.client().query(found, &[]).await else { return };
    for row in rows {
        let (name, mark) = (row.get::<_, String>(0), row.get::<_, Option<String>>(1));
        let age = mark.as_deref().and_then(|mark| mark.strip_prefix(MARK)?.parse::<u64>().ok());
        if age.is_some_and(|at| now.saturating_sub(at) > LEFT_OVER) && !name.contains('"') {
            let _ = conn.client().batch_execute(&format!("DROP DATABASE IF EXISTS \"{name}\"")).await;
        }
    }
}

async fn create(conn: &Conn, name: &str, user: &str) -> Result<(), Error> {
    let statement = format!("CREATE DATABASE \"{name}\"");
    let mut tries = 0;
    loop {
        let Err(error) = conn.client().batch_execute(&statement).await else { return Ok(()) };
        let code = error.code();
        // The template is busy for a moment while another database is made.
        if code == Some(&SqlState::OBJECT_IN_USE) && tries < 20 {
            tries += 1;
            tokio::time::sleep(Duration::from_millis(100 * tries)).await;
            continue;
        }
        if code == Some(&SqlState::INSUFFICIENT_PRIVILEGE) {
            return Err(refused(format!(
                "the user \"{user}\" may not create databases, which a fresh database for each test needs. Run \
                 ALTER ROLE \"{user}\" CREATEDB on the test server, or give Client(app, fresh=False)"
            )));
        }
        return Err(refused(format!("the test database {name} could not be made: {}", said(&error))));
    }
}

/// `step` is `create` or `drop`.
pub(crate) async fn test_database(entry: &str, pairs: &[(String, String)], step: &str, name: &str, flavor: &str) -> Result<(), Error> {
    if !v2_sdk::test::on() {
        return Err(refused("only the test client may use this: vector2.testing.Client"));
    }
    // The user who changes the schema also makes and drops the database.
    let (settings, _) = login::settings(entry, pairs, true, flavor).map_err(|why| refused(why.to_string()))?;
    match step {
        "create" => {
            let base = value(pairs, "name");
            if !right_name(base, name) {
                return Err(refused(format!("{name} is no name for a test database of {base}")));
            }
            let conn = connect(&settings).await?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
            sweep(&conn, now).await;
            create(&conn, name, &settings.user).await?;
            {
                let mut list = made();
                list.retain(|one| one.entry != entry);
                list.push(Made { entry: entry.to_owned(), base: base.to_owned(), name: name.to_owned() });
            }
            let mark = format!("COMMENT ON DATABASE \"{name}\" IS '{MARK}{now}'");
            conn.client().batch_execute(&mark).await.map_err(|error| refused(said(&error)))
        }
        "drop" => {
            let ours = {
                let mut list = made();
                let found = list.iter().position(|one| one.entry == entry && one.name == name);
                found.map(|at| list.remove(at)).is_some()
            };
            // Not made here, for example because the create failed: nothing to drop.
            if !ours {
                return Ok(());
            }
            let conn = connect(&settings).await?;
            let statement = format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)");
            conn.client().batch_execute(&statement).await.map_err(|error| {
                refused(format!("the test database {name} could not be dropped: {}", said(&error)))
            })
        }
        _ => Err(refused("the step is create or drop")),
    }
}

#[cfg(test)]
mod tests {
    use super::right_name;

    #[test]
    fn only_a_name_made_from_the_entry_can_be_made() {
        assert!(right_name("app_test", "app_test_v2t_19ab"));
        assert!(right_name("a_very_long_name_of_a_test_database", "a_very_long_name_v2t_1"));
        for name in ["app_test", "other_v2t_1", "app_test_v2t_", "_v2t_1", "app_test_v2t_1\"; DROP", "postgres"] {
            assert!(!right_name("app_test", name), "{name}");
        }
        assert!(right_name("app.test", "app_test_v2t_1"));
        assert!(!right_name("app_test", &format!("app_test_v2t_{}", "a".repeat(60))));
    }
}
