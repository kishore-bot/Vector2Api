//! The guard of the databases, and the files that are made new. Both read
//! `vector.toml` with the engine's own reader, so they see the sections that
//! the database modules get.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use v2_config::{Config, EntryKind};
use v2_sdk::Error;

const KINDS: [&str; 5] = ["postgres", "mysql", "sqlite", "mongodb", "neo4j"];
const MEMORY: &str = ":memory:";
/// The files that SQLite keeps beside its database.
const BESIDE: [&str; 3] = ["-wal", "-shm", "-journal"];

/// One SQLite file that a test may make new.
#[derive(Debug, PartialEq, Eq)]
pub struct File {
    pub entry: String,
    pub path: PathBuf,
}

fn refused(message: String) -> Error {
    Error::refused("not_a_test_database", message)
}

/// Whether `test` is a word of the name: `app_test`, `test-app`. Not `latest`.
pub fn marked(name: &str) -> bool {
    name.split(|one: char| !one.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("test") || word.eq_ignore_ascii_case("tests"))
}

fn stem_marked(path: &Path) -> bool {
    path.file_stem().and_then(|stem| stem.to_str()).is_some_and(marked)
}

/// The database kind whose data is in a folder of this computer.
const LOCAL_STORE: &str = "local";

/// The stricter guard of a fuzz run, which calls routes with made-up input.
/// Every database is SQLite, in memory or in a file that only this run made:
/// with `new`, no such file is there yet. A database on a server is refused
/// whatever its name says.
///
/// # Errors
/// The flavor is not `dev`, or the app has data that a fuzz run could harm.
pub fn guard_fuzz(folder: &Path, flavor: &str, new: bool) -> Result<Vec<File>, Error> {
    if flavor != "dev" {
        return Err(refused(format!("fuzz runs only in the flavor dev, and this app uses {flavor}")));
    }
    let files = guard(folder, flavor)?;
    let mut config = Config::open(folder, flavor, true).map_err(|error| refused(error.to_string()))?;
    for one in config.entry_kinds() {
        let here = one.path();
        if one.kind == LOCAL_STORE {
            return Err(refused(format!(
                "[{here}] kind = \"local\" keeps files in a folder of this computer, and a fuzz run could change \
                 or delete them. Take it out for the dev flavor"
            )));
        }
        if KINDS.contains(&one.kind.as_str()) && one.kind != "sqlite" {
            return Err(refused(format!(
                "[{here}] kind = \"{}\" is a database on a server. A fuzz run works only on SQLite files that it \
                 makes itself. Use [flavors.dev.{here}] kind = \"sqlite\"",
                one.kind
            )));
        }
    }
    if new && let Some(there) = files.iter().flat_map(with_beside).find(|path| path.exists()) {
        return Err(refused(format!(
            "{} is there already. A fuzz run works only on a database that it makes itself, and removes it at \
             the end. Delete the file or name another with [flavors.dev.db]",
            there.display()
        )));
    }
    Ok(files)
}

/// The file of a database and those that SQLite keeps beside it.
fn with_beside(file: &File) -> impl Iterator<Item = PathBuf> {
    let beside = BESIDE.map(|end| {
        let mut name = file.path.clone().into_os_string();
        name.push(end);
        PathBuf::from(name)
    });
    beside.into_iter().chain([file.path.clone()])
}

/// The PostgreSQL entries of the app with the database each names, for which a
/// fresh run makes one of its own.
///
/// # Errors
/// The settings cannot be read.
pub fn servers(folder: &Path, flavor: &str) -> Result<Vec<(String, String)>, Error> {
    let mut config = Config::open(folder, flavor, true).map_err(|error| refused(error.to_string()))?;
    let entries = config.entry_kinds();
    let servers = entries.iter().filter(|one| one.kind == "postgres");
    let named = servers.map(|one| {
        let name = one.table.get("name").and_then(|value| value.as_str()).unwrap_or_default();
        (one.entry.clone(), name.to_owned())
    });
    Ok(named.collect())
}

/// Every database of the app. Gives the SQLite files among them.
///
/// # Errors
/// The settings cannot be read, or a database is not marked for tests.
pub fn guard(folder: &Path, flavor: &str) -> Result<Vec<File>, Error> {
    if folder.as_os_str().is_empty() {
        return Err(refused(
            "the app was made with config=, so its databases cannot be checked. Take config= away \
             and let the app read vector.toml"
                .into(),
        ));
    }
    // Sealed: no secret is opened, so no key is needed.
    let mut config = Config::open(folder, flavor, true).map_err(|error| refused(error.to_string()))?;
    check(folder, &config.entry_kinds())
}

fn check(folder: &Path, entries: &[EntryKind]) -> Result<Vec<File>, Error> {
    let mut files = Vec::new();
    for one in entries.iter().filter(|one| KINDS.contains(&one.kind.as_str())) {
        let here = one.path();
        let name = one.table.get("name").and_then(|value| value.as_str()).unwrap_or_default();
        if one.kind != "sqlite" {
            if !marked(name) {
                return Err(refused(format!(
                    "[{here}] name = \"{name}\" is not marked for tests, so no test runs on it. \
                     Use a database with the word test in its name, such as \"app_test\", for \
                     example with [flavors.dev.{here}]"
                )));
            }
            continue;
        }
        if name == MEMORY {
            continue;
        }
        files.push(file(folder, &here, &one.entry, name)?);
    }
    Ok(files)
}

fn file(folder: &Path, here: &str, entry: &str, name: &str) -> Result<File, Error> {
    let given = Path::new(name);
    let climbs = !given.is_absolute() && given.components().any(|part| part == Component::ParentDir);
    let path = folder.join(given);
    // A link with a test name must not lead to a real database.
    let real = match fs::canonicalize(&path) {
        Ok(real) => real,
        Err(error) if error.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(&path).is_err() => path.clone(),
        Err(error) => return Err(refused(format!("[{here}] name = \"{name}\" cannot be followed: {error}"))),
    };
    if name.is_empty() || name.starts_with(':') || climbs || !stem_marked(given) || !stem_marked(&real) {
        return Err(refused(format!(
            "[{here}] name = \"{name}\" is not a database for tests, so no test runs on it. Use \
             \":memory:\" or a file with the word test in its name, such as \"app_test.db\", for \
             example with [flavors.dev.{here}]"
        )));
    }
    Ok(File { entry: entry.to_owned(), path })
}

/// Removes the files of a database that [`guard`] let through.
///
/// # Errors
/// A file is there and cannot be removed.
pub fn remove(files: &[File]) -> Result<(), Error> {
    for path in files.iter().flat_map(with_beside) {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(Error::failed("test_database", format!("{}: {error}", path.display())));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{guard, guard_fuzz, marked, remove};

    #[test]
    fn test_is_a_word_and_not_a_part_of_one() {
        for name in ["test", "app_test", "test-app", "app.tests", "APP_TEST"] {
            assert!(marked(name), "{name}");
        }
        for name in ["app", "latest", "contest", "testing", "attest_app", ""] {
            assert!(!marked(name), "{name}");
        }
    }

    fn app(settings: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        fs::write(folder.path().join("vector.toml"), settings).expect("written");
        folder
    }

    #[test]
    fn a_real_database_is_refused_and_never_removed() {
        for settings in [
            "[db]\nkind = \"sqlite\"\nname = \"app.db\"\n",
            "[db]\nkind = \"postgres\"\nname = \"shop\"\n",
            "[db]\nkind = \"sqlite\"\nname = \":memory:\"\n[db.logs]\nkind = \"mysql\"\nname = \"logs\"\n",
            "[db]\nkind = \"mongodb\"\n",
        ] {
            let folder = app(settings);
            assert!(guard(folder.path(), "dev").is_err(), "{settings}");
        }
    }

    #[test]
    fn the_flavor_names_the_test_database() {
        let folder = app("[db]\nkind = \"sqlite\"\nname = \"app.db\"\n[flavors.dev.db]\nname = \"app_test.db\"\n");
        fs::write(folder.path().join("app_test.db"), "x").expect("written");
        fs::write(folder.path().join("app.db"), "x").expect("written");
        let files = guard(folder.path(), "dev").expect("marked");
        remove(&files).expect("removed");
        assert!(!folder.path().join("app_test.db").exists());
        assert!(folder.path().join("app.db").exists());
        assert!(guard(folder.path(), "uat").is_err());
    }

    #[test]
    fn a_fuzz_run_takes_only_a_sqlite_file_that_it_makes() {
        let sqlite = "[db]\nkind = \"sqlite\"\nname = \"app_test.db\"\n";
        let folder = app(sqlite);
        assert_eq!(guard_fuzz(folder.path(), "dev", true).expect("nothing is there").len(), 1);
        fs::write(folder.path().join("app_test.db"), "kept").expect("written");
        assert!(guard_fuzz(folder.path(), "dev", true).is_err());
        assert!(guard_fuzz(folder.path(), "dev", false).is_ok());
        assert_eq!(fs::read(folder.path().join("app_test.db")).expect("there"), b"kept");
        for settings in [
            "[db]\nkind = \"postgres\"\nname = \"app_test\"\n",
            "[db]\nkind = \"mongodb\"\nname = \"app_test\"\n",
            "[storage]\nkind = \"local\"\n",
        ] {
            assert!(guard_fuzz(app(settings).path(), "dev", true).is_err(), "{settings}");
        }
        assert!(guard_fuzz(app(sqlite).path(), "uat", true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_real_database_is_refused() {
        let folder = app("[db]\nkind = \"sqlite\"\nname = \"app_test.db\"\n");
        fs::write(folder.path().join("real.db"), "x").expect("written");
        std::os::unix::fs::symlink(folder.path().join("real.db"), folder.path().join("app_test.db")).expect("linked");
        assert!(guard(folder.path(), "dev").is_err());
    }

    #[test]
    fn an_app_without_its_folder_is_refused() {
        assert!(guard(std::path::Path::new(""), "dev").is_err());
    }
}
