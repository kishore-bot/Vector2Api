//! A run of MySQL with a fake server that keeps one table: a stop after each
//! step, two migrators, a change by hand and a database without history (not run).

mod common;

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use common::block_on;
use common::db::App;
use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Error, Options, Sql, run_command};
use v2_sql::MySql;

/// The table `orders` as `information_schema` would list it, by column name, and
/// what the migrations keep.
#[derive(Default)]
struct Server {
    columns: BTreeSet<String>,
    history: Vec<(String, String)>,
    journal: BTreeSet<String>,
    made_history: bool,
    /// Another connection holds the lock.
    locked: bool,
    /// A statement with this text fails once.
    stop_at: Option<String>,
    /// The statement at this place fails once, counted from 0 in `seen`.
    stop_after: Option<usize>,
    seen: Vec<String>,
}

fn kind(column: &str) -> [&'static str; 3] {
    match column {
        "id" => ["bigint", "NO", "auto_increment"],
        "tenant" => ["char(36)", "NO", ""],
        "code" | "status" => ["text", "NO", ""],
        _ => ["text", "YES", ""],
    }
}

impl Server {
    fn answer(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        self.seen.push(sql.to_owned());
        if self.stop_at.as_ref().is_some_and(|text| sql.contains(text.as_str())) {
            self.stop_at = None;
            return Err("Broken(\"stopped\")".into());
        }
        if self.stop_after == Some(self.seen.len() - 1) {
            self.stop_after = None;
            return Err("Broken(\"stopped\")".into());
        }
        let one = |cell: &str| vec![vec![cell.to_owned()]];
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        Ok(if sql.starts_with("SELECT GET_LOCK") {
            one(if self.locked { "0" } else { "1" })
        } else if sql.starts_with("SELECT VERSION()") {
            one("8.4.0")
        } else if sql.starts_with("SELECT COUNT(*) FROM information_schema.tables") {
            one(if self.made_history { "1" } else { "0" })
        } else if sql.starts_with("SELECT table_type") {
            if self.columns.is_empty() { Vec::new() } else { one("BASE TABLE") }
        } else if sql.starts_with("SELECT column_name") {
            self.columns
                .iter()
                .map(|name| {
                    let [kind, nullable, extra] = kind(name);
                    row(&[name, kind, nullable, "0", "", extra, ""])
                })
                .collect()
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
            self.journal.insert(args[0].clone());
            Vec::new()
        } else if sql.starts_with("DELETE FROM vector2_migration_steps") {
            self.journal.remove(&args[0]);
            Vec::new()
        } else if sql.starts_with("INSERT IGNORE INTO vector2_migrations") {
            self.history.push((args[0].clone(), args[1].clone()));
            Vec::new()
        } else if sql.starts_with("DELETE FROM vector2_migrations") {
            self.history.retain(|(version, _)| *version != args[0]);
            Vec::new()
        } else if sql.starts_with("SELECT EXISTS") {
            one("0")
        } else if sql.starts_with("CREATE TABLE \"orders\"") {
            self.columns = ["id", "tenant", "code", "status"].map(str::to_owned).into();
            Vec::new()
        } else if let Some(name) = sql.split("DROP COLUMN \"").nth(1).and_then(|rest| rest.split('"').next()) {
            self.columns.remove(name);
            Vec::new()
        } else if let Some(name) = sql.split("ADD COLUMN \"").nth(1).and_then(|rest| rest.split('"').next()) {
            if !self.columns.insert(name.to_owned()) {
                return Err("Broken(\"1060: duplicate column name\")".into());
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

    fn pause(&mut self, _time: Duration) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

fn catalog(extra: &[&str]) -> Catalog {
    let mut model = common::orders();
    model.unique.clear();
    model.index.clear();
    model.tenant = None;
    for name in extra {
        model.fields.push(common::field(name, v2_db::model::Kind::Text, true));
    }
    Catalog { models: vec![model] }
}

fn run(app: &App, server: &mut Server, catalog: &Catalog, word: &str) -> Result<(i64, String), Error> {
    with(app, server, catalog, &[word], "dev", &Options::default())
}

fn with(
    app: &App,
    server: &mut Server,
    catalog: &Catalog,
    words: &[&str],
    flavor: &str,
    options: &Options,
) -> Result<(i64, String), Error> {
    let call = CommandCall {
        folder: app.folder.clone(),
        entry: String::new(),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        flavor: flavor.to_owned(),
    };
    block_on(run_command(server, &MySql, catalog, call, options))
}

/// The table as `create` left it, and one revision file for it.
fn made() -> (App, Server) {
    let app = App::new();
    let columns = ["id", "tenant", "code", "status"].map(str::to_owned).into();
    let mut server = Server { columns, ..Server::default() };
    run(&app, &mut server, &catalog(&[]), "migrate").expect("taken over");
    (app, server)
}

#[test]
fn a_table_without_history_is_recorded_and_not_made() {
    let (_app, server) = made();
    assert_eq!(server.history.len(), 1);
    assert!(!server.seen.iter().any(|sql| sql.starts_with("CREATE TABLE \"orders\"")));
}

#[test]
fn a_takeover_of_many_revisions_goes_on_after_a_stop() {
    // Three revision files, as another database of the app made them.
    let (app, mut first) = made();
    let wanted = catalog(&["one", "two"]);
    run(&app, &mut first, &catalog(&["one"]), "migrate").expect("second");
    run(&app, &mut first, &wanted, "migrate").expect("third");
    for at in 0.. {
        let mut server = Server { columns: first.columns.clone(), stop_after: Some(at), ..Server::default() };
        let answer = run(&app, &mut server, &wanted, "migrate");
        let stopped = server.stop_after.is_none();
        if answer.is_err() {
            run(&app, &mut server, &wanted, "migrate").unwrap_or_else(|error| panic!("at {at}: {error}"));
        }
        assert_eq!(server.history, first.history, "at {at}");
        assert!(!server.seen.iter().any(|sql| sql.starts_with("ALTER TABLE")), "at {at}");
        if !stopped {
            break;
        }
    }
}

#[test]
fn a_stop_at_every_statement_goes_on_and_nothing_runs_twice() {
    let wanted = catalog(&["one", "two"]);
    for at in 0.. {
        let (app, mut server) = made();
        let start = server.seen.len();
        server.stop_after = Some(start + at);
        let answer = run(&app, &mut server, &wanted, "migrate");
        let stopped = server.stop_after.is_none();
        if answer.is_err() {
            // The fake refuses a column that is there, as the server does.
            run(&app, &mut server, &wanted, "migrate").unwrap_or_else(|error| panic!("at {at}: {error}"));
        }
        assert_eq!(server.history.len(), 2, "at {at}");
        assert!(server.columns.contains("one") && server.columns.contains("two"), "at {at}");
        if !stopped {
            break;
        }
    }
}

#[test]
fn a_second_migrator_is_told_that_one_runs() {
    let (app, mut server) = made();
    server.locked = true;
    assert_eq!(run(&app, &mut server, &catalog(&[]), "migrate"), Err(Error::Busy));
}

#[test]
fn a_change_by_hand_is_drift() {
    let (app, mut server) = made();
    server.columns.insert("by_hand".into());
    assert!(matches!(run(&app, &mut server, &catalog(&[]), "migrate"), Err(Error::Drift(_))));
}

#[test]
fn a_rollback_drops_the_added_column() {
    let (app, mut server) = made();
    let wanted = catalog(&["one"]);
    run(&app, &mut server, &wanted, "migrate").expect("second");
    let (code, text) = run(&app, &mut server, &wanted, "rollback").expect("asked");
    assert_eq!(code, 3, "{text}");
    let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
    let words = ["rollback", "--approve", digest];
    with(&app, &mut server, &wanted, &words, "dev", &Options::default()).expect("rolled back");
    assert_eq!(server.history.len(), 1);
    assert!(!server.columns.contains("one") && server.journal.is_empty());
}

#[test]
fn a_migration_that_stopped_anywhere_is_rolled_back_and_runs_again() {
    let wanted = catalog(&["one", "two"]);
    let mut halves = 0;
    for at in 0.. {
        let (app, mut server) = made();
        server.stop_after = Some(server.seen.len() + at);
        let _ = run(&app, &mut server, &wanted, "migrate");
        let stopped = server.stop_after.is_none();
        if server.history.len() == 1 && !server.journal.is_empty() {
            halves += 1;
            let (code, text) = run(&app, &mut server, &wanted, "rollback").unwrap_or_else(|error| panic!("at {at}: {error}"));
            assert_eq!(code, 3, "{text}");
            let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
            let words = ["rollback", "--approve", digest];
            with(&app, &mut server, &wanted, &words, "dev", &Options::default()).unwrap_or_else(|error| panic!("at {at}: {error}"));
            assert!(!server.columns.contains("one") && !server.columns.contains("two"), "at {at}");
            assert!(server.history.len() == 1 && server.journal.is_empty(), "at {at}");
            run(&app, &mut server, &wanted, "migrate").unwrap_or_else(|error| panic!("at {at}: {error}"));
            assert!(server.columns.contains("one") && server.columns.contains("two"), "at {at}");
        }
        if !stopped {
            break;
        }
    }
    assert!(halves >= 3, "{halves}");
}

#[test]
fn a_half_done_migration_beside_a_change_by_hand_is_drift() {
    let (app, mut server) = made();
    let wanted = catalog(&["one", "two"]);
    server.stop_at = Some("ADD COLUMN \"two\"".into());
    run(&app, &mut server, &wanted, "migrate").expect_err("stopped");
    server.columns.insert("by_hand".into());
    let error = run(&app, &mut server, &wanted, "rollback").expect_err("refused").to_string();
    assert!(error.contains("orders.by_hand"), "{error}");
}

#[test]
fn a_start_applies_with_the_flag_and_with_the_key() {
    let at_start = Options { at_start: true, ..Options::default() };
    for (words, options) in [(&["start", "--migrate"][..], Options::default()), (&["start"][..], at_start)] {
        let app = App::new();
        let mut server = Server::default();
        run(&app, &mut server, &catalog(&[]), "generate").expect("written");
        let (code, text) = with(&app, &mut server, &catalog(&[]), words, "release", &options).expect("applied");
        assert_eq!((code, server.history.len(), server.columns.len()), (0, 1, 4), "{text}");
    }
}

#[test]
fn a_database_without_history_is_never_made_smaller() {
    let app = App::new();
    let columns = ["id", "tenant", "code", "status", "legacy"].map(str::to_owned).into();
    let mut server = Server { columns, ..Server::default() };
    // `dev` writes no file for it, and a file that is there is not run.
    let error = run(&app, &mut server, &catalog(&[]), "migrate").expect_err("refused");
    assert!(error.to_string().contains("orders.legacy"), "{error}");
    assert!(!app.folder.join("migrations").exists());
    run(&app, &mut Server::default(), &catalog(&[]), "generate").expect("written");
    for words in [&["migrate"][..], &["migrate", "--approve", "anything"][..], &["start", "--migrate"][..]] {
        let answer = with(&app, &mut server, &catalog(&[]), words, "release", &Options::default());
        let error = answer.expect_err("refused").to_string();
        assert!(error.contains("orders.legacy") && error.contains("remove them by hand"), "{error}");
    }
    assert!(server.columns.contains("legacy") && server.history.is_empty());
}
