//! A module with its own tables (`v2-db-use`) on SQLite in memory: fixture
//! `store` and the module `sqlite`. Build both first (`cargo build -p
//! v2-fixture-store -p v2-sqlite`). Not run yet: run after all coding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, KindEntry, Loaded, Section, Set, Value as Setting, load};

mod common;
use common::{block_on, install, manifest};

const USES: &str = "uses = [\n\
    { service = \"db.load/1\", entry = \"database\" },\n\
    { service = \"db.run/1\", entry = \"database\" },\n\
    { service = \"db.begin/1\", entry = \"database\" },\n\
    { service = \"db.end/1\", entry = \"database\" },\n\
]\n";

struct App {
    _root: TempDir,
    set: Arc<Set>,
}

/// Puts the library of a real module into `root/name/`.
fn install_module(root: &Path, name: &str, manifest: &str) {
    let folder = root.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let file = format!("{}v2_{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    fs::copy(target.join("debug").join(file), folder.join(v2_loader::LIBRARY)).expect("the module is built");
}

fn app() -> App {
    let root = TempDir::new().expect("temp");
    let db = format!("{}library = false\n", manifest("db"));
    fs::create_dir_all(root.path().join("db")).expect("folder");
    fs::write(root.path().join("db/module.toml"), db).expect("manifest");
    let gives = "needs = [\"db\"]\ngives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n";
    install_module(root.path(), "sqlite", &format!("{}{gives}", manifest("sqlite")));
    install(root.path(), "store", &format!("{}{USES}", manifest("store")));
    let loaded: Vec<Loaded> = ["db", "sqlite", "store"].map(|name| load(root.path(), name).expect("loads")).into();

    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text(":memory:".into()));
    let mut sqlite = Section::empty();
    sqlite.set("folder", Setting::Text(root.path().display().to_string()));
    sqlite.add_entry("", entry);
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let set = Set::open(&loaded, &[("sqlite".into(), sqlite)], kinds, 64).expect("opens");
    App { _root: root, set: Arc::new(set) }
}

impl App {
    fn call(&self, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
        let args = Cell::list(args).expect("short");
        let target = self.set.target(service, "").expect("given");
        block_on(self.set.call(target, &args))
    }

    fn number(&self, service: &str, args: &[Cell<'_>]) -> i64 {
        match self.call(service, args).expect("answers").cell() {
            Value::Int(number) => number,
            other => panic!("{other:?}"),
        }
    }

    fn taken(&self, many: i64, seconds: i64, token: &str) -> usize {
        let args = [Cell::int(many), Cell::int(seconds), Cell::text(token).expect("short")];
        match self.call("store.take/1", &args).expect("takes").cell() {
            Value::List(rows) => rows.len(),
            other => panic!("{other:?}"),
        }
    }

    fn add(&self, name: &str) -> i64 {
        self.number("store.add/1", &[Cell::text(name).expect("short")])
    }
}

#[test]
fn a_name_that_is_taken_is_told_to_the_module() {
    let app = app();
    assert!(app.add("a") > 0);
    assert_eq!(app.add("a"), 0);
}

#[test]
fn a_job_is_given_once_and_ended_only_with_its_token() {
    let app = app();
    let id = app.add("a");
    assert_eq!(app.taken(10, 60, "one"), 1);
    assert_eq!(app.taken(10, 60, "two"), 0);
    let done = |token: &str| app.number("store.done/1", &[Cell::int(id), Cell::text(token).expect("short")]);
    assert_eq!(done("two"), 0);
    assert_eq!(done("one"), 1);
    assert_eq!(app.number("store.clean/1", &[Cell::int(10)]), 1);
}

#[test]
fn a_lease_that_ended_is_taken_again() {
    let app = app();
    app.add("a");
    assert_eq!(app.taken(10, -1, "one"), 1);
    assert_eq!(app.taken(10, 60, "two"), 1);
}

#[test]
fn a_failed_step_rolls_the_whole_transaction_back() {
    let app = app();
    app.add("b");
    let args = [Cell::text("a").expect("short"), Cell::text("b").expect("short")];
    assert!(app.call("store.pair/1", &args).is_err());
    assert!(app.add("a") > 0, "the first row of the pair was not kept");
}

/// `db.begin/1` with the number of a caller: SQLite has one writer, so the answer
/// is NULL at once and nothing waits.
#[test]
fn a_second_writer_under_its_caller_gets_null() {
    let app = app();
    app.call("store.load/1", &[]).expect("loads");
    let entry = || Cell::text("").expect("short");
    let begun = app.number("db.begin/1", &[entry(), Cell::bool(true)]);
    let child = app.call("db.begin/1", &[entry(), Cell::bool(true), Cell::int(begun)]).expect("answers");
    assert!(matches!(child.cell(), Value::Null));
    app.call("db.end/1", &[Cell::int(begun), Cell::bool(false)]).expect("ends");
    let next = app.number("db.begin/1", &[entry(), Cell::bool(true), Cell::int(begun)]);
    assert!(next > begun, "the caller has ended, so the writer is free");
}
