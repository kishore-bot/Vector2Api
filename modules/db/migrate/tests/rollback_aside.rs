//! A rollback that drops a table looks at it again under a side name, where
//! nothing writes, and a stop after any step loses no table (fake MySQL).

mod common;

use std::collections::BTreeMap;
use std::future::Future;

use common::block_on;
use common::db::App;
use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Error, Options, Sql, Table, mongo, run_command};
use v2_sql::MySql;

/// Tables with their number of rows; every table has the columns of `orders`.
#[derive(Default)]
struct Server {
    tables: BTreeMap<String, u32>,
    history: Vec<(String, String)>,
    journal: Vec<String>,
    made_history: bool,
    /// Writes a row into this table right after the first look at it.
    late: Option<String>,
    stop_after: Option<usize>,
    seen: Vec<String>,
    /// A statement with this text fails once.
    stop_at: Option<String>,
}

/// The names in `"..."` of a statement.
fn quoted(sql: &str) -> Vec<&str> {
    sql.split('"').skip(1).step_by(2).collect()
}

impl Server {
    fn answer(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        self.seen.push(sql.to_owned());
        if self.stop_at.as_ref().is_some_and(|text| sql.starts_with(text.as_str())) {
            self.stop_at = None;
            return Err("Broken(\"stopped\")".into());
        }
        if self.stop_after == Some(self.seen.len() - 1) {
            self.stop_after = None;
            return Err("Broken(\"stopped\")".into());
        }
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        let one = |cell: &str| vec![row(&[cell])];
        let named = |name: &String| self.tables.contains_key(name);
        Ok(if sql.starts_with("SELECT GET_LOCK") {
            one("1")
        } else if sql.starts_with("SELECT VERSION()") {
            one("8.4.0")
        } else if sql.starts_with("SELECT COUNT(*) FROM information_schema.tables") {
            let there = if args[0].starts_with("vector2_migration") { self.made_history } else { named(&args[0]) };
            one(if there { "1" } else { "0" })
        } else if sql.starts_with("SELECT table_name FROM information_schema.tables") {
            self.tables.keys().filter(|name| name.starts_with("vector2_side_")).map(|name| row(&[name])).collect()
        } else if sql.starts_with("SELECT table_type") {
            if named(&args[0]) { one("BASE TABLE") } else { Vec::new() }
        } else if sql.starts_with("SELECT column_name") {
            [("id", "bigint", "auto_increment"), ("tenant", "char(36)", ""), ("code", "text", ""), ("status", "text", "")]
                .map(|(name, kind, extra)| row(&[name, kind, "NO", "0", "", extra, ""]))
                .into()
        } else if sql.starts_with("SELECT index_name") {
            vec![row(&["PRIMARY", "0", "BTREE", "id"])]
        } else if sql.starts_with("SELECT CAST(version") {
            self.history.iter().map(|(v, c)| row(&[v, c])).collect()
        } else if sql.starts_with("SELECT COUNT(*) FROM vector2_migration_steps") {
            let done = self.history.len();
            let open = self.journal.iter().any(|version| version.parse::<usize>().is_ok_and(|v| v > done));
            one(if open { "1" } else { "0" })
        } else if sql.starts_with("CREATE TABLE IF NOT EXISTS vector2_migrations") {
            self.made_history = true;
            Vec::new()
        } else if sql.starts_with("REPLACE INTO") {
            self.journal.push(args[0].clone());
            Vec::new()
        } else if sql.starts_with("DELETE FROM vector2_migration_steps") {
            self.journal.retain(|version| *version != args[0]);
            Vec::new()
        } else if sql.starts_with("INSERT IGNORE INTO vector2_migrations") {
            self.history.push((args[0].clone(), args[1].clone()));
            Vec::new()
        } else if sql.starts_with("DELETE FROM vector2_migrations") {
            self.history.retain(|(version, _)| *version != args[0]);
            Vec::new()
        } else if sql.starts_with("SELECT EXISTS") {
            let table = quoted(sql)[0].to_owned();
            let rows = *self.tables.get(&table).ok_or("Broken(\"1146: no such table\")")?;
            if self.late.as_ref() == Some(&table) {
                self.late = None;
                self.tables.insert(table, rows + 1);
            }
            one(if rows == 0 { "0" } else { "1" })
        } else if sql.starts_with("CREATE TABLE IF NOT EXISTS") {
            Vec::new()
        } else if sql.starts_with("CREATE TABLE") {
            let table = quoted(sql)[0].to_owned();
            if self.tables.insert(table, 0).is_some() {
                return Err("Broken(\"1050: table exists\")".into());
            }
            Vec::new()
        } else if sql.starts_with("RENAME TABLE") {
            let names = quoted(sql);
            if named(&names[1].to_owned()) {
                return Err("Broken(\"1050: table exists\")".into());
            }
            let rows = self.tables.remove(names[0]).ok_or("Broken(\"1146: no such table\")")?;
            self.tables.insert(names[1].to_owned(), rows);
            Vec::new()
        } else if sql.starts_with("DROP TABLE") {
            for table in quoted(sql) {
                self.tables.remove(table).ok_or("Broken(\"1051: unknown table\")")?;
            }
            Vec::new()
        } else {
            Vec::new()
        })
    }
}

impl Sql for Server {
    fn rows(&mut self, sql: &str, args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        std::future::ready(self.answer(sql, args))
    }
}

fn catalog(tables: &[&str]) -> Catalog {
    let model = |table: &&str| {
        let mut model = common::orders();
        model.name = (*table).into();
        model.table = (*table).into();
        model.unique.clear();
        model.index.clear();
        model.tenant = None;
        model
    };
    Catalog { models: tables.iter().map(model).collect() }
}

fn run(app: &App, server: &mut Server, words: &[&str]) -> Result<(i64, String), Error> {
    let call = CommandCall {
        folder: app.folder.clone(),
        entry: String::new(),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        flavor: "dev".to_owned(),
    };
    block_on(run_command(server, &MySql, &catalog(&["orders", "notes"]), call, &Options::default()))
}

/// `orders` taken over, and a second revision that made `notes`.
fn made() -> (App, Server) {
    let app = App::new();
    let mut server = Server { tables: [("orders".to_owned(), 1)].into(), ..Server::default() };
    let call = CommandCall {
        folder: app.folder.clone(),
        entry: String::new(),
        words: vec!["migrate".to_owned()],
        flavor: "dev".to_owned(),
    };
    block_on(run_command(&mut server, &MySql, &catalog(&["orders"]), call, &Options::default())).expect("taken over");
    run(&app, &mut server, &["migrate"]).expect("notes");
    (app, server)
}

/// The words that approve the rollback.
fn approved(app: &App, server: &mut Server) -> String {
    let (code, text) = run(app, server, &["rollback"]).expect("asked");
    assert_eq!(code, 3, "{text}");
    text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest").to_owned()
}

#[test]
fn an_empty_new_table_is_dropped_by_a_rollback() {
    let (app, mut server) = made();
    let digest = approved(&app, &mut server);
    run(&app, &mut server, &["rollback", "--approve", &digest]).expect("rolled back");
    assert_eq!(server.tables.keys().collect::<Vec<_>>(), ["orders"]);
    assert_eq!((server.history.len(), server.journal.len()), (1, 0));
}

#[test]
fn a_row_written_after_the_first_look_keeps_the_table_and_the_history() {
    let (app, mut server) = made();
    let digest = approved(&app, &mut server);
    server.late = Some("notes".into());
    let error = run(&app, &mut server, &["rollback", "--approve", &digest]).expect_err("refused");
    assert!(error.to_string().contains("stored data in notes"), "{error}");
    assert_eq!(server.tables.get("notes"), Some(&1));
    assert_eq!(server.tables.len(), 2);
    assert_eq!((server.history.len(), server.journal.len()), (2, 0));
}

/// The second revision made its table and stopped before it was recorded.
fn half_done() -> (App, Server) {
    let (app, mut server) = made();
    server.history.pop();
    server.journal.push("2".into());
    (app, server)
}

#[test]
fn a_half_done_migration_is_rolled_back_to_the_one_before() {
    let (app, mut server) = half_done();
    let digest = approved(&app, &mut server);
    run(&app, &mut server, &["rollback", "--approve", &digest]).expect("rolled back");
    assert_eq!(server.tables.keys().collect::<Vec<_>>(), ["orders"]);
    assert_eq!((server.history.len(), server.journal.len()), (1, 0));
    // The file waits again, and can run.
    run(&app, &mut server, &["migrate"]).expect("applied");
    assert_eq!((server.tables.len(), server.history.len()), (2, 2));
}

#[test]
fn a_half_done_migration_with_rows_in_its_new_table_keeps_them() {
    let (app, mut server) = half_done();
    server.tables.insert("notes".into(), 1);
    let digest = approved(&app, &mut server);
    let error = run(&app, &mut server, &["rollback", "--approve", &digest]).expect_err("refused").to_string();
    assert!(error.contains("stored data in notes"), "{error}");
    assert_eq!(server.tables.get("notes"), Some(&1));
    assert_eq!((server.history.len(), server.journal.len()), (1, 1));
}

#[test]
fn a_rollback_that_was_stopped_can_be_run_again() {
    for at in 0.. {
        let (app, mut server) = made();
        let digest = approved(&app, &mut server);
        server.stop_after = Some(server.seen.len() + at);
        let answer = run(&app, &mut server, &["rollback", "--approve", &digest]);
        let stopped = server.stop_after.is_none();
        if answer.is_err() && !(server.history.len() == 1 && server.journal.is_empty()) {
            let digest = approved(&app, &mut server);
            run(&app, &mut server, &["rollback", "--approve", &digest]).unwrap_or_else(|error| panic!("at {at}: {error}"));
        }
        assert_eq!(server.tables.keys().collect::<Vec<_>>(), ["orders"], "at {at}");
        assert_eq!((server.history.len(), server.journal.len()), (1, 0), "at {at}");
        if !stopped {
            break;
        }
    }
}

#[test]
fn a_rename_that_fails_gives_the_names_back_at_once() {
    let app = App::new();
    let mut server = Server { tables: [("orders".to_owned(), 1)].into(), ..Server::default() };
    let tables = ["orders", "notes", "tags"];
    for upto in [1, 3] {
        let call = CommandCall {
            folder: app.folder.clone(),
            entry: String::new(),
            words: vec!["migrate".to_owned()],
            flavor: "dev".to_owned(),
        };
        block_on(run_command(&mut server, &MySql, &catalog(&tables[..upto]), call, &Options::default())).expect("made");
    }
    let rollback = |server: &mut Server, words: &[&str]| {
        let call = CommandCall {
            folder: app.folder.clone(),
            entry: String::new(),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            flavor: "dev".to_owned(),
        };
        block_on(run_command(server, &MySql, &catalog(&tables), call, &Options::default()))
    };
    let (_, text) = rollback(&mut server, &["rollback"]).expect("asked");
    let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest").to_owned();
    // The second of the two new tables.
    server.stop_at = Some("RENAME TABLE \"tags\"".into());
    rollback(&mut server, &["rollback", "--approve", &digest]).expect_err("failed");
    assert_eq!(server.tables.keys().collect::<Vec<_>>(), ["notes", "orders", "tags"]);
    assert_eq!((server.history.len(), server.journal.len()), (2, 0));
}

#[test]
fn a_stop_at_every_statement_of_a_rollback_is_repaired_by_the_next_migrate() {
    for at in 0.. {
        let (app, mut server) = made();
        let digest = approved(&app, &mut server);
        server.stop_after = Some(server.seen.len() + at);
        let answer = run(&app, &mut server, &["rollback", "--approve", &digest]);
        let stopped = server.stop_after.is_none();
        if answer.is_err() {
            run(&app, &mut server, &["migrate"]).unwrap_or_else(|error| panic!("at {at}: {error}"));
            assert_eq!(server.tables.keys().collect::<Vec<_>>(), ["notes", "orders"], "at {at}");
            assert_eq!(server.history.len(), 2, "at {at}");
        }
        if !stopped {
            break;
        }
    }
}

/// A MongoDB of collections with their number of documents, without indexes.
#[derive(Default)]
struct Documents {
    collections: BTreeMap<String, u32>,
    history: Vec<(String, String)>,
    marks: Vec<String>,
    /// A document comes into this collection right after the first look at it.
    late: Option<String>,
}

fn between<'a>(text: &'a str, start: &str) -> &'a str {
    text.split_once(start).and_then(|(_, rest)| rest.split(['"', ',', '}']).next()).unwrap_or_default()
}

impl Documents {
    fn answer(&mut self, sql: &str) -> Result<Vec<Vec<String>>, String> {
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        let yes = || vec![row(&["true"])];
        Ok(if sql.starts_with("{\"findAndModify\"") {
            yes()
        } else if sql.starts_with("{\"find\":\"vector2_migrations\"") {
            self.history.iter().map(|(v, c)| row(&[v, c])).collect()
        } else if sql.starts_with("{\"update\":\"vector2_migrations\"") {
            self.history.push((between(sql, "\"_id\":").into(), between(sql, "\"checksum\":\"").into()));
            Vec::new()
        } else if sql.starts_with("{\"delete\":\"vector2_migrations\"") {
            let gone = between(sql, "\"_id\":").to_owned();
            self.history.retain(|(version, _)| *version != gone);
            Vec::new()
        } else if sql.starts_with("{\"update\":\"vector2_migration_running\"") {
            self.marks.push(between(sql, "\"_id\":").into());
            Vec::new()
        } else if sql.starts_with("{\"delete\":\"vector2_migration_running\"") {
            let gone = between(sql, "\"_id\":").to_owned();
            self.marks.retain(|mark| *mark != gone);
            Vec::new()
        } else if sql.starts_with("{\"vector2Marked\"") {
            let done = self.history.len();
            vec![row(&[&self.marks.iter().any(|mark| mark.parse::<usize>().is_ok_and(|v| v > done)).to_string()])]
        } else if sql.starts_with("{\"listCollections\"") {
            let side = sql.contains("$regex");
            let name = between(sql, "\"name\":\"");
            let named = |one: &&String| if side { one.starts_with("vector2_side_") } else { *one == name };
            self.collections.keys().filter(named).map(|name| row(&[name])).collect()
        } else if sql.starts_with("{\"find\":\"vector2_kept\"") {
            Vec::new()
        } else if sql.starts_with("{\"find\":") {
            let name = between(sql, "\"find\":\"").to_owned();
            let count = self.collections.get(&name).copied().unwrap_or(0);
            if self.late.as_ref() == Some(&name) {
                self.late = None;
                self.collections.insert(name, count + 1);
            }
            if count == 0 { Vec::new() } else { yes() }
        } else if sql.starts_with("{\"create\":") {
            self.collections.insert(between(sql, "\"create\":\"").into(), 0);
            Vec::new()
        } else if sql.starts_with("{\"vector2Rename\"") {
            let (from, to) = (between(sql, "\"vector2Rename\":\""), between(sql, "\"to\":\""));
            let count = self.collections.remove(from).ok_or("source namespace does not exist")?;
            assert!(self.collections.insert(to.into(), count).is_none(), "never over a collection");
            Vec::new()
        } else if sql.starts_with("{\"drop\":") {
            self.collections.remove(between(sql, "\"drop\":\""));
            Vec::new()
        } else {
            Vec::new()
        })
    }
}

impl Sql for Documents {
    fn rows(&mut self, sql: &str, _args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        std::future::ready(self.answer(sql))
    }

    fn rows_held(
        &mut self,
        statement: &str,
        _renew: &str,
        _every: std::time::Duration,
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        std::future::ready(self.answer(statement))
    }
}

fn documents(app: &App, server: &mut Documents, tables: &[&str], words: &[&str]) -> Result<(i64, String), Error> {
    let wanted = tables.iter().map(|table| ((*table).to_owned(), Table::default())).collect();
    let call = CommandCall {
        folder: app.folder.clone(),
        entry: String::new(),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        flavor: "dev".to_owned(),
    };
    block_on(run_command(server, &mongo(wanted), &catalog(tables), call, &Options::default()))
}

#[test]
fn mongodb_looks_again_under_a_side_name_before_it_drops_a_collection() {
    for late in [false, true] {
        let app = App::new();
        let mut server = Documents::default();
        documents(&app, &mut server, &["orders"], &["migrate"]).expect("orders");
        documents(&app, &mut server, &["orders", "notes"], &["migrate"]).expect("notes");
        let (code, text) = documents(&app, &mut server, &["orders", "notes"], &["rollback"]).expect("asked");
        assert_eq!(code, 3, "{text}");
        let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
        server.late = late.then(|| "notes".to_owned());
        let answer = documents(&app, &mut server, &["orders", "notes"], &["rollback", "--approve", digest]);
        if late {
            assert!(answer.expect_err("refused").to_string().contains("stored data in notes"));
            assert_eq!(server.collections.get("notes"), Some(&1));
            assert_eq!((server.history.len(), server.collections.len()), (2, 2));
        } else {
            answer.expect("rolled back");
            assert_eq!(server.collections.keys().collect::<Vec<_>>(), ["orders"]);
            assert_eq!(server.history.len(), 1);
        }
    }
}
