//! The migrations on a real database file. Compiled and not run (the owner's rule).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model};
use v2_migrate::{CommandCall, Error, Options, Sql};

use super::sql::CommandSql;
use crate::backend::SqliteSettings;
use crate::lane::{Lane, Lease};
use crate::settings::Target;

fn field(name: &str, kind: Kind) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable: false,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

fn catalog(extra: &[(&str, bool)]) -> Catalog {
    let mut id = field("id", Kind::Int);
    id.made = Some(Made::Key);
    let mut fields = vec![id, field("code", Kind::Text)];
    for (name, nullable) in extra {
        let mut one = field(name, Kind::Text);
        one.nullable = *nullable;
        fields.push(one);
    }
    let model = Model {
        name: "Order".into(),
        table: "orders".into(),
        fields,
        key: FieldId(0),
        tenant: None,
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: vec![vec![FieldId(1)]],
    };
    Catalog { models: vec![model] }
}

/// A folder of its own with the database file and the migration files.
struct App {
    folder: PathBuf,
}

impl App {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("v2-sqlite-migrate-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("a folder");
        Self { folder }
    }

    async fn open(&self) -> (Lease, CommandSql) {
        let target = Target::File(self.folder.join("app.db"));
        let lane = Arc::new(Lane::new(target, false, 1, Duration::from_secs(2)));
        let lease = lane.lease().await.expect("a connection");
        let sql = CommandSql::new(lease.worker().clone());
        (lease, sql)
    }

    async fn run<S: Sql>(&self, sql: &mut S, catalog: &Catalog, words: &[&str]) -> Result<(i64, String), Error> {
        self.with(sql, catalog, words, "dev", false).await
    }

    async fn with<S: Sql>(
        &self,
        sql: &mut S,
        catalog: &Catalog,
        words: &[&str],
        flavor: &str,
        at_start: bool,
    ) -> Result<(i64, String), Error> {
        let call = CommandCall {
            folder: self.folder.clone(),
            entry: String::new(),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            flavor: flavor.to_owned(),
        };
        let options = Options { wait: Duration::from_millis(300), at_start, ..Options::default() };
        v2_migrate::run_command(sql, &v2_sql::Sqlite, catalog, call, &options).await
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn one<S: Sql>(sql: &mut S, query: &str) -> String {
    let rows = sql.rows(query, &[]).await.expect("a query");
    rows.into_iter().flatten().collect::<Vec<_>>().join("|")
}

async fn apply(sql: &mut CommandSql, statements: &[&str]) {
    for statement in statements {
        sql.rows(statement, &[]).await.expect("a statement");
    }
}

const SCHEMA: &str = "SELECT group_concat(sql, ';') FROM sqlite_master WHERE tbl_name = 'orders'";

/// Fails the statement at `at`, counted from 0, as a crash there would.
struct Stops<'a> {
    inner: &'a mut CommandSql,
    at: usize,
    seen: usize,
}

impl Sql for Stops<'_> {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        self.seen += 1;
        if self.seen == self.at + 1 {
            return Err("Broken(\"stopped\")".into());
        }
        self.inner.rows(sql, args).await
    }
}

#[tokio::test]
async fn a_stop_at_any_statement_keeps_nothing_and_leaves_the_links_on() {
    for at in 0.. {
        let app = App::new();
        let (_lease, mut sql) = app.open().await;
        app.run(&mut sql, &catalog(&[("note", true)]), &["migrate"]).await.expect("first");
        apply(&mut sql, &["INSERT INTO orders (code, note) VALUES ('a', 'n')"]).await;
        let before = one(&mut sql, SCHEMA).await;
        // The second migration removes a column: the table is made new.
        app.run(&mut sql, &catalog(&[]), &["generate"]).await.expect("written");
        let (_, text) = app.run(&mut sql, &catalog(&[]), &["inspect"]).await.expect("looked");
        let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
        let mut stops = Stops { inner: &mut sql, at, seen: 0 };
        let answer = app.run(&mut stops, &catalog(&[]), &["migrate", "--approve", digest]).await;
        let stopped = stops.seen > at;
        if answer.is_err() {
            assert_eq!(one(&mut sql, SCHEMA).await, before, "stopped at {at}");
            assert_eq!(one(&mut sql, "PRAGMA foreign_keys").await, "1", "stopped at {at}");
        }
        assert_eq!(one(&mut sql, "SELECT code FROM orders").await, "a", "stopped at {at}");
        if !stopped {
            answer.expect("applied when nothing stops it");
            break;
        }
    }
}

#[tokio::test]
async fn a_memory_database_is_left_alone() {
    let pairs = [("kind", "sqlite"), ("name", ":memory:")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    let settings = SqliteSettings::for_test(pairs.into(), std::env::temp_dir());
    for (word, said) in [("start", false), ("dev", false), ("migrate", true)] {
        let answer = super::run(&settings, "", &catalog(&[]), "", vec![word.to_owned()], "release").await;
        let (code, text) = answer.expect("answered");
        assert_eq!((code, text.is_empty()), (0, !said), "{word}: {text}");
    }
}

#[tokio::test]
async fn a_second_migrator_waits_and_then_gives_up() {
    let app = App::new();
    let (_first, mut holder) = app.open().await;
    let (_second, mut sql) = app.open().await;
    apply(&mut holder, &["BEGIN IMMEDIATE"]).await;
    let answer = app.run(&mut sql, &catalog(&[]), &["migrate"]).await;
    assert_eq!(answer.expect_err("busy"), Error::Busy);
    apply(&mut holder, &["ROLLBACK"]).await;
    app.run(&mut sql, &catalog(&[]), &["migrate"]).await.expect("free now");
}

#[tokio::test]
async fn tables_of_create_are_taken_over_without_a_statement_on_them() {
    let app = App::new();
    let (_lease, mut sql) = app.open().await;
    for made in v2_sql::create(&catalog(&[]), &v2_sql::Sqlite).expect("create") {
        apply(&mut sql, &[made.sql.as_str()]).await;
    }
    apply(&mut sql, &["INSERT INTO orders (code) VALUES ('a')"]).await;
    let (code, text) = app.run(&mut sql, &catalog(&[]), &["migrate"]).await.expect("taken over");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Recorded 1 migration"), "{text}");
    assert_eq!(one(&mut sql, "SELECT count(*) FROM orders").await, "1");
}

#[tokio::test]
async fn tables_without_a_history_that_differ_are_changed_and_not_called_drift() {
    let app = App::new();
    let (_lease, mut sql) = app.open().await;
    for made in v2_sql::create(&catalog(&[]), &v2_sql::Sqlite).expect("create") {
        apply(&mut sql, &[made.sql.as_str()]).await;
    }
    let (code, text) = app.run(&mut sql, &catalog(&[("note", true)]), &["migrate"]).await.expect("changed");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("ADD COLUMN \"note\""), "{text}");
}

#[tokio::test]
async fn a_change_by_hand_is_drift() {
    let app = App::new();
    let (_lease, mut sql) = app.open().await;
    app.run(&mut sql, &catalog(&[]), &["migrate"]).await.expect("made");
    apply(&mut sql, &["ALTER TABLE orders ADD COLUMN by_hand TEXT"]).await;
    let answer = app.run(&mut sql, &catalog(&[]), &["migrate"]).await;
    assert!(matches!(answer, Err(Error::Drift(_))));
}

#[tokio::test]
async fn rollback_refuses_to_delete_a_value() {
    let app = App::new();
    let (_lease, mut sql) = app.open().await;
    app.run(&mut sql, &catalog(&[]), &["migrate"]).await.expect("first");
    app.run(&mut sql, &catalog(&[("note", true)]), &["migrate"]).await.expect("second");
    apply(&mut sql, &["INSERT INTO orders (code, note) VALUES ('a', 'kept')"]).await;
    let (_, text) = app.run(&mut sql, &catalog(&[("note", true)]), &["rollback"]).await.expect("asked");
    let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
    let words = ["rollback", "--approve", digest];
    let answer = app.run(&mut sql, &catalog(&[("note", true)]), &words).await;
    assert!(matches!(answer, Err(Error::Rollback(_))));
}

#[tokio::test]
async fn a_start_applies_with_the_flag_and_with_the_key() {
    for (words, at_start) in [(&["start", "--migrate"][..], false), (&["start"][..], true)] {
        let app = App::new();
        let (_lease, mut sql) = app.open().await;
        app.run(&mut sql, &catalog(&[]), &["generate"]).await.expect("written");
        let answer = app.with(&mut sql, &catalog(&[]), words, "release", at_start).await;
        assert_eq!(answer.expect("applied").0, 0);
        assert_eq!(one(&mut sql, "SELECT count(*) FROM vector2_migrations").await, "1");
    }
}

#[tokio::test]
async fn a_database_without_history_is_never_made_smaller() {
    let app = App::new();
    let (_lease, mut sql) = app.open().await;
    for made in v2_sql::create(&catalog(&[("legacy", true)]), &v2_sql::Sqlite).expect("create") {
        apply(&mut sql, &[made.sql.as_str()]).await;
    }
    apply(&mut sql, &["INSERT INTO orders (code, legacy) VALUES ('a', 'kept')"]).await;
    app.run(&mut sql, &catalog(&[]), &["generate"]).await.expect_err("no file for it");
    for words in [&["migrate"][..], &["migrate", "--approve", "anything"][..]] {
        let error = app.run(&mut sql, &catalog(&[]), words).await.expect_err("refused").to_string();
        assert!(error.contains("orders.legacy"), "{error}");
    }
    assert_eq!(one(&mut sql, "SELECT legacy FROM orders").await, "kept");
}
