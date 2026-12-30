//! The statements of MongoDB and Neo4j, and runs with fake servers: a stop after a
//! step, two migrators, a change by hand, double values and a database without
//! history (not run).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;

use common::block_on;
use common::db::App;
use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Database, Error, Options, Risk, Snapshot, Sql, Table, mongo, mongo_index, neo4j, neo4j_rule, run_command};

fn snapshot(entries: &[(bool, String, String)]) -> Snapshot {
    let mut table = Table::default();
    for (unique, fields, text) in entries {
        if *unique { &mut table.rules } else { &mut table.indexes }.insert(fields.clone(), text.clone());
    }
    Snapshot::from([("orders".to_owned(), table)])
}

fn wanted() -> Snapshot {
    snapshot(&[
        mongo_index("orders_id_pkey", "id:1", true, "", false),
        mongo_index("orders_tenant_code_key", "tenant:1,code:1", true, "", false),
    ])
}

fn statements<D: Database>(database: &D, before: &Snapshot, after: &Snapshot) -> Vec<(Risk, String)> {
    let steps = database.plan(before, after, &BTreeMap::new()).expect("planned");
    steps.into_iter().map(|step| (step.risk, step.sql)).collect()
}

#[test]
fn mongodb_keeps_the_order_of_the_keys_and_removes_a_rule_without_tenant() {
    let database = mongo(wanted());
    let made = statements(&database, &Snapshot::new(), &wanted());
    assert_eq!(made[0].1, "{\"create\":\"orders\"}");
    assert_eq!(
        made[2].1,
        "{\"createIndexes\":\"orders\",\"indexes\":[{\"key\":{\"tenant\":1,\"code\":1},\
         \"name\":\"orders_tenant_code_key\",\"unique\":true}]}"
    );
    assert!(made.iter().all(|(risk, _)| *risk == Risk::Safe));
    // The unique index of 1.0.0, without the tenant, and under another name.
    let old = snapshot(&[mongo_index("id_1", "id:1", true, "", false), mongo_index("code_1", "code:1", true, "", false)]);
    let changed = statements(&database, &old, &wanted());
    assert_eq!(changed[0], (Risk::Review, "{\"dropIndexes\":\"orders\",\"index\":{\"code\":1}}".to_owned()));
    assert_eq!(changed[1].0, Risk::Review, "a unique rule on data needs a person");
    assert_eq!(changed.len(), 2, "the same fields under another name stay");
}

#[test]
fn neo4j_writes_cypher_and_removes_rules_without_touching_nodes() {
    let rule = neo4j_rule("UNIQUE", "orders_code_unique", &["code".to_owned()]);
    let after = snapshot(std::slice::from_ref(&rule));
    let database = neo4j(after.clone());
    assert_eq!(
        statements(&database, &Snapshot::new(), &after),
        [(
            Risk::Safe,
            "CREATE CONSTRAINT `orders_code_unique` IF NOT EXISTS FOR (n:`orders`) REQUIRE (n.`code`) IS UNIQUE"
                .to_owned()
        )]
    );
    assert_eq!(
        statements(&database, &after, &Snapshot::new()),
        [(Risk::Review, "DROP CONSTRAINT `orders_code_unique` IF EXISTS".to_owned())]
    );
}

/// A MongoDB that keeps the indexes of one collection.
#[derive(Default)]
struct Server {
    collection: bool,
    /// `name -> [name, fields, unique, partial, text field]`.
    indexes: BTreeMap<String, Vec<String>>,
    history: Vec<(String, String)>,
    marks: BTreeSet<String>,
    kept: BTreeSet<(String, String)>,
    /// The token of the lock that is held.
    lock: Option<String>,
    /// The statement with this text fails once, with this answer.
    fail: Option<(String, String)>,
    /// With the statement that has this text, another run takes the lock.
    steal: Option<String>,
    /// Statements that were run with the lock renewed beside them.
    held: Vec<String>,
}

fn between<'a>(text: &'a str, start: &str, end: char) -> &'a str {
    text.split_once(start).and_then(|(_, rest)| rest.split(end).next()).unwrap_or_default()
}

impl Server {
    fn answer(&mut self, sql: &str) -> Result<Vec<Vec<String>>, String> {
        if self.fail.as_ref().is_some_and(|(text, _)| sql.contains(text.as_str())) {
            return Err(self.fail.take().map(|(_, error)| error).unwrap_or_default());
        }
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        if self.steal.as_ref().is_some_and(|text| sql.contains(text.as_str())) {
            self.steal = None;
            self.lock = Some("thief".into());
        }
        let token = between(sql, "\"token\":\"", '"').to_owned();
        if sql.starts_with("{\"update\":\"vector2_migration_lock\"") {
            if self.lock.is_some() {
                return Err("E11000 duplicate key".into());
            }
            self.lock = Some(token);
            return Ok(Vec::new());
        }
        if sql.starts_with("{\"findAndModify\"") {
            let ours = self.lock.as_ref() == Some(&token);
            return Ok(if ours { vec![row(&["true"])] } else { Vec::new() });
        }
        if sql.starts_with("{\"delete\":\"vector2_migration_lock\"") {
            if self.lock.as_ref() == Some(&token) {
                self.lock = None;
            }
            return Ok(Vec::new());
        }
        Ok(if sql.starts_with("{\"find\":\"vector2_kept\"") {
            self.kept.iter().map(|(table, name)| row(&[table, name])).collect()
        } else if sql.starts_with("{\"update\":\"vector2_kept\"") {
            let one = (between(sql, "\"table\":\"", '"').to_owned(), between(sql, "\"name\":\"", '"').to_owned());
            self.kept.insert(one);
            Vec::new()
        } else if sql.starts_with("{\"find\":\"vector2_migrations\"") {
            self.history.iter().map(|(v, c)| row(&[v, c])).collect()
        } else if sql.starts_with("{\"update\":\"vector2_migrations\"") {
            self.history.push((between(sql, "\"_id\":", '}').to_owned(), between(sql, "\"checksum\":\"", '"').to_owned()));
            Vec::new()
        } else if sql.starts_with("{\"delete\":\"vector2_migrations\"") {
            let gone = between(sql, "\"_id\":", '}').to_owned();
            self.history.retain(|(version, _)| *version != gone);
            Vec::new()
        } else if sql.starts_with("{\"dropIndexes\"") {
            let fields = between(sql, "\"index\":{", '}').replace('"', "");
            self.indexes.retain(|_, index| index[1] != fields);
            Vec::new()
        } else if sql.starts_with("{\"update\":\"vector2_migration_running\"") {
            self.marks.insert(between(sql, "\"_id\":", '}').to_owned());
            Vec::new()
        } else if sql.starts_with("{\"delete\":\"vector2_migration_running\"") {
            self.marks.remove(between(sql, "\"_id\":", '}'));
            Vec::new()
        } else if sql.starts_with("{\"vector2Marked\"") {
            let done = self.history.len();
            vec![row(&[&self.marks.iter().any(|mark| mark.parse::<usize>().is_ok_and(|v| v > done)).to_string()])]
        } else if sql.starts_with("{\"listCollections\"") {
            if self.collection { vec![row(&["orders"])] } else { Vec::new() }
        } else if sql.starts_with("{\"listIndexes\"") {
            self.indexes.values().cloned().collect()
        } else if sql.starts_with("{\"create\"") {
            assert!(!self.collection, "made twice");
            self.collection = true;
            Vec::new()
        } else if sql.starts_with("{\"createIndexes\"") {
            let name = between(sql, "\"name\":\"", '"').to_owned();
            let fields = between(sql, "\"key\":{", '}').replace('"', "");
            let unique = sql.contains("\"unique\":true").to_string();
            let index = row(&[&name, &fields, &unique, "", ""]);
            assert!(self.indexes.insert(name, index).is_none(), "made twice");
            Vec::new()
        } else {
            Vec::new()
        })
    }
}

impl Sql for Server {
    fn rows_held(
        &mut self,
        statement: &str,
        renew: &str,
        _every: Duration,
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        assert!(renew.starts_with("{\"findAndModify\""));
        self.held.push(statement.to_owned());
        std::future::ready(self.answer(statement))
    }

    fn rows(&mut self, sql: &str, _args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        std::future::ready(self.answer(sql))
    }

    fn pause(&mut self, _time: Duration) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

fn migrate(app: &App, server: &mut Server) -> Result<(i64, String), Error> {
    words(app, server, &["migrate"])
}

fn words(app: &App, server: &mut Server, given: &[&str]) -> Result<(i64, String), Error> {
    with(app, server, mongo(wanted()), given, "dev", &Options::default())
}

fn with<S: Sql, D: Database>(
    app: &App,
    server: &mut S,
    database: D,
    given: &[&str],
    flavor: &str,
    options: &Options,
) -> Result<(i64, String), Error> {
    let call = CommandCall {
        folder: app.folder.clone(),
        entry: String::new(),
        words: given.iter().map(|word| (*word).to_owned()).collect(),
        flavor: flavor.to_owned(),
    };
    let catalog = Catalog { models: vec![common::orders()] };
    block_on(run_command(server, &database, &catalog, call, options))
}

#[test]
fn a_stop_after_a_step_goes_on_and_nothing_is_made_twice() {
    for stop in ["createIndexes", "\"name\":\"orders_tenant_code_key\"", "{\"update\":\"vector2_migrations\""] {
        let app = App::new();
        let mut server = Server { fail: Some((stop.into(), "stopped".into())), ..Server::default() };
        assert!(migrate(&app, &mut server).is_err(), "{stop}");
        assert!(server.history.is_empty(), "{stop}");
        migrate(&app, &mut server).expect(stop);
        assert_eq!((server.history.len(), server.indexes.len()), (1, 2), "{stop}");
        assert!(server.marks.is_empty(), "{stop}");
    }
}

#[test]
fn a_second_migrator_is_told_that_one_runs() {
    // The lock of a run that is at work, with its token.
    let mut server = Server { lock: Some("other".into()), ..Server::default() };
    let answer = migrate(&App::new(), &mut server);
    assert_eq!(answer, Err(Error::Busy));
    assert_eq!(server.lock.as_deref(), Some("other"), "a foreign lock is never removed");
    assert!(server.history.is_empty() && server.indexes.is_empty());
}

#[test]
fn what_create_made_is_taken_over_and_only_recorded() {
    let app = App::new();
    let mut server = Server { collection: true, ..Server::default() };
    for (name, fields) in [("orders_id_pkey", "id:1"), ("orders_tenant_code_key", "tenant:1,code:1")] {
        let row = [name, fields, "true", "", ""].map(str::to_owned).into();
        server.indexes.insert(name.to_owned(), row);
    }
    let (code, text) = migrate(&app, &mut server).expect("taken over");
    assert_eq!(code, 0, "{text}");
    assert_eq!((server.history.len(), server.indexes.len()), (1, 2));
}

#[test]
fn a_change_by_hand_is_drift() {
    let app = App::new();
    let mut server = Server::default();
    migrate(&app, &mut server).expect("made");
    let row = ["by_hand", "code:1", "false", "", ""].map(str::to_owned).into();
    server.indexes.insert("by_hand".into(), row);
    assert!(matches!(migrate(&app, &mut server), Err(Error::Drift(_))));
}

#[test]
fn double_values_are_named_by_how_to_find_them_and_never_shown() {
    let app = App::new();
    let answer = "E11000 duplicate key error dup key: { code: \"secret-value\" }";
    let mut server = Server { collection: true, ..Server::default() };
    server.fail = Some(("orders_tenant_code_key".into(), answer.into()));
    let pkey = ["orders_id_pkey", "id:1", "true", "", ""].map(str::to_owned).into();
    server.indexes.insert("orders_id_pkey".into(), pkey);
    // A unique rule on a collection that exists needs a yes.
    let (code, text) = migrate(&app, &mut server).expect("asked");
    assert_eq!(code, 3, "{text}");
    let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest");
    let error = words(&app, &mut server, &["migrate", "--approve", digest]).expect_err("refused");
    let shown = error.to_string();
    assert!(shown.contains("db.orders.aggregate") && !shown.contains("secret-value"), "{shown}");
}

/// A Neo4j that keeps the unique rules of one label.
#[derive(Default)]
struct Graph {
    kept: BTreeSet<(String, String)>,
    /// `name -> property`.
    rules: BTreeMap<String, String>,
    history: Vec<(String, String)>,
    marks: BTreeSet<String>,
    lock: Option<String>,
    fail: Option<String>,
    steal: Option<String>,
    /// `name -> property` of the plain indexes.
    indexes: BTreeMap<String, String>,
    held: Vec<String>,
}

impl Graph {
    fn answer(&mut self, sql: &str) -> Result<Vec<Vec<String>>, String> {
        if self.fail.as_ref().is_some_and(|text| sql.contains(text.as_str())) {
            self.fail = None;
            return Err("stopped".into());
        }
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        let version = || between(sql, "version: ", '}').to_owned();
        if self.steal.as_ref().is_some_and(|text| sql.contains(text.as_str())) {
            self.steal = None;
            self.lock = Some("thief".into());
        }
        let token = between(sql, "l.token = '", '\'').to_owned();
        if sql.starts_with("MATCH (k:Vector2Kept)") {
            return Ok(self.kept.iter().map(|(table, name)| row(&[table, name])).collect());
        }
        Ok(if sql.starts_with("MERGE (l:Vector2MigrationLock") {
            if self.lock.is_some() {
                return Ok(Vec::new());
            }
            self.lock = Some(token);
            vec![row(&["true"])]
        } else if sql.starts_with("MATCH (l:Vector2MigrationLock") {
            let ours = self.lock.as_ref() == Some(&token);
            if ours && sql.contains("REMOVE") {
                self.lock = None;
            }
            if ours { vec![row(&["true"])] } else { Vec::new() }
        } else if sql.starts_with("MATCH (m:Vector2Migration {") {
            let gone = version();
            self.history.retain(|(v, _)| *v != gone);
            Vec::new()
        } else if sql.starts_with("CREATE INDEX `") {
            let name = between(sql, "INDEX `", '`').to_owned();
            self.indexes.insert(name, between(sql, "ON (n.`", '`').to_owned());
            Vec::new()
        } else if sql.starts_with("DROP INDEX") {
            self.indexes.remove(between(sql, "INDEX `", '`'));
            Vec::new()
        } else if sql.starts_with("MATCH (m:Vector2Migration)") {
            self.history.iter().map(|(v, c)| row(&[v, c])).collect()
        } else if sql.starts_with("MERGE (m:Vector2Migration ") {
            self.history.push((version(), between(sql, "checksum = '", '\'').to_owned()));
            Vec::new()
        } else if sql.starts_with("MERGE (:Vector2MigrationRunning") {
            self.marks.insert(version());
            Vec::new()
        } else if sql.starts_with("MATCH (r:Vector2MigrationRunning") {
            self.marks.remove(&version());
            Vec::new()
        } else if sql.starts_with("OPTIONAL MATCH") {
            let done = self.history.len();
            vec![row(&[&self.marks.iter().any(|mark| mark.parse::<usize>().is_ok_and(|v| v > done)).to_string()])]
        } else if sql.starts_with("SHOW CONSTRAINTS") {
            self.rules.iter().map(|(name, property)| row(&[name, "UNIQUENESS", "orders", property])).collect()
        } else if sql.starts_with("SHOW INDEXES") {
            // A row without a label, as a lookup index of the server would give.
            let mut rows = vec![row(&["index_lookup", "LOOKUP"])];
            rows.extend(self.indexes.iter().map(|(name, property)| row(&[name, "RANGE", "orders", property])));
            rows
        } else if sql.starts_with("CREATE CONSTRAINT `") {
            let name = between(sql, "CONSTRAINT `", '`').to_owned();
            self.rules.insert(name, between(sql, "REQUIRE (n.`", '`').to_owned());
            Vec::new()
        } else if sql.starts_with("DROP CONSTRAINT") {
            self.rules.remove(between(sql, "CONSTRAINT `", '`'));
            Vec::new()
        } else {
            Vec::new()
        })
    }
}

impl Sql for Graph {
    fn rows_held(
        &mut self,
        statement: &str,
        renew: &str,
        _every: Duration,
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        assert!(renew.starts_with("MATCH (l:Vector2MigrationLock"));
        self.held.push(statement.to_owned());
        std::future::ready(self.answer(statement))
    }

    fn rows(&mut self, sql: &str, args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        if sql.starts_with("MERGE (:Vector2Kept") {
            self.kept.insert((args[0].clone(), args[1].clone()));
        }
        std::future::ready(self.answer(sql))
    }

    fn pause(&mut self, _time: Duration) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

fn neo_wanted(index: bool) -> Snapshot {
    let one = |kind: &str, name: &str, property: &str| neo4j_rule(kind, name, &[property.to_owned()]);
    let mut rules = vec![one("UNIQUE", "orders_id_unique", "id"), one("UNIQUE", "orders_code_unique", "code")];
    if index {
        rules.push(one("INDEX", "orders_status_index", "status"));
    }
    snapshot(&rules)
}

fn graph(app: &App, server: &mut Graph) -> Result<(i64, String), Error> {
    with(app, server, neo4j(neo_wanted(false)), &["migrate"], "dev", &Options::default())
}

#[test]
fn neo4j_goes_on_after_a_stop_and_skips_rows_of_no_label() {
    let app = App::new();
    let mut server = Graph { fail: Some("orders_id_unique".into()), ..Graph::default() };
    assert!(graph(&app, &mut server).is_err());
    assert!(server.history.is_empty());
    graph(&app, &mut server).expect("goes on");
    assert_eq!((server.history.len(), server.rules.len()), (1, 2));
    assert!(server.marks.is_empty());
}

#[test]
fn neo4j_waits_for_the_lock_and_sees_a_change_by_hand() {
    let app = App::new();
    let mut server = Graph { lock: Some("other".into()), ..Graph::default() };
    assert_eq!(graph(&app, &mut server), Err(Error::Busy));
    assert_eq!(server.lock.as_deref(), Some("other"), "a foreign lock is never removed");
    server.lock = None;
    graph(&app, &mut server).expect("made");
    server.rules.insert("by_hand".into(), "status".into());
    assert!(matches!(graph(&app, &mut server), Err(Error::Drift(_))));
}

#[test]
fn neo4j_takes_over_a_rule_of_another_name_and_only_records_it() {
    let app = App::new();
    let mut server = Graph::default();
    server.rules.insert("old_id".into(), "id".into());
    server.rules.insert("old_code".into(), "code".into());
    let (code, text) = graph(&app, &mut server).expect("taken over");
    assert_eq!(code, 0, "{text}");
    assert_eq!(server.rules.keys().collect::<Vec<_>>(), ["old_code", "old_id"]);
}

/// The statements that a run with the lock renewed beside it must include.
fn renewed(held: &[String], text: &str) -> bool {
    held.iter().any(|statement| statement.contains(text))
}

#[test]
fn a_lost_lock_stops_the_run_and_nothing_more_is_written() {
    let app = App::new();
    let mut server = Server { steal: Some("createIndexes".into()), ..Server::default() };
    assert_eq!(migrate(&app, &mut server), Err(Error::LockLost));
    assert!(server.history.is_empty(), "the history is not written");
    assert_eq!(server.indexes.len(), 1, "the statement that ran is the last one");
    assert_eq!(server.lock.as_deref(), Some("thief"), "the lock of the other run stays");
    assert!(renewed(&server.held, "createIndexes"));

    let mut graph_server = Graph { steal: Some("CREATE CONSTRAINT `".into()), ..Graph::default() };
    let app = App::new();
    assert_eq!(graph(&app, &mut graph_server), Err(Error::LockLost));
    assert!(graph_server.history.is_empty() && graph_server.rules.len() == 1);
    assert_eq!(graph_server.lock.as_deref(), Some("thief"));
}

#[test]
fn a_run_that_ends_gives_its_lock_back_and_renews_beside_long_statements() {
    let app = App::new();
    let mut server = Server::default();
    migrate(&app, &mut server).expect("made");
    assert!(server.lock.is_none());
    let mut graph_server = Graph::default();
    let app = App::new();
    graph(&app, &mut graph_server).expect("made");
    assert!(graph_server.lock.is_none());
    assert!(renewed(&graph_server.held, "db.awaitIndexes"));
}

fn mongo_with_status() -> Snapshot {
    snapshot(&[
        mongo_index("orders_id_pkey", "id:1", true, "", false),
        mongo_index("orders_tenant_code_key", "tenant:1,code:1", true, "", false),
        mongo_index("orders_status_idx", "status:1", false, "", false),
    ])
}

fn digest(text: &str) -> &str {
    text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest")
}

/// The new release stops in its migration, and the old one is put back: its files end
/// before the one that stopped. It must serve, as it does after one that ended.
#[test]
fn the_release_before_a_migration_that_stopped_starts_with_a_warning() {
    let app = App::new();
    let options = Options::default();
    let mut server = Server::default();
    migrate(&app, &mut server).expect("first");
    server.fail = Some(("orders_status_idx".into(), "stopped".into()));
    let new = || mongo(mongo_with_status());
    assert!(with(&app, &mut server, new(), &["migrate"], "dev", &options).is_err());
    assert_eq!((server.history.len(), server.marks.len()), (1, 1));

    // The new release itself is behind and says so.
    let (code, text) = with(&app, &mut server, new(), &["start"], "release", &options).expect("answered");
    assert!(code == 3 && text.contains("0002_"), "{code} {text}");

    let folder = app.folder.join("migrations");
    let newest = std::fs::read_dir(&folder).expect("files").map(|one| one.expect("file").path());
    let newest: Vec<_> = newest.filter(|path| path.to_string_lossy().contains("0002_")).collect();
    assert!(!newest.is_empty());
    let kept: Vec<_> = newest.iter().map(|path| (path, std::fs::read(path).expect("read"))).collect();
    newest.iter().for_each(|path| std::fs::remove_file(path).expect("removed"));
    for words in [&["start"][..], &["start", "--migrate"]] {
        let before = (server.history.len(), server.indexes.len(), server.marks.len());
        let (code, text) = with(&app, &mut server, mongo(wanted()), words, "release", &options).expect("answered");
        assert_eq!(code, 4, "{words:?} {text}");
        assert!(text.starts_with("warning: ") && text.contains("did not end"), "{text}");
        assert_eq!((server.history.len(), server.indexes.len(), server.marks.len()), before, "nothing is changed");
    }

    // The repaired new release goes on from there.
    kept.iter().for_each(|(path, text)| std::fs::write(path, text).expect("written"));
    with(&app, &mut server, new(), &["migrate"], "dev", &options).expect("goes on");
    assert_eq!((server.history.len(), server.indexes.len(), server.marks.len()), (2, 3, 0));
}

#[test]
fn mongodb_rolls_an_index_back() {
    let app = App::new();
    let mut server = Server::default();
    migrate(&app, &mut server).expect("first");
    let options = Options::default();
    let two = || mongo(mongo_with_status());
    with(&app, &mut server, two(), &["migrate"], "dev", &options).expect("second");
    assert_eq!((server.history.len(), server.indexes.len()), (2, 3));
    let (code, text) = with(&app, &mut server, two(), &["rollback"], "dev", &options).expect("asked");
    assert_eq!(code, 3, "{text}");
    let words = ["rollback", "--approve", digest(&text)];
    with(&app, &mut server, two(), &words, "dev", &options).expect("rolled back");
    assert_eq!((server.history.len(), server.indexes.len()), (1, 2));
    assert!(server.marks.is_empty() && server.lock.is_none());
}

#[test]
fn neo4j_rolls_an_index_back() {
    let app = App::new();
    let mut server = Graph::default();
    graph(&app, &mut server).expect("first");
    let options = Options::default();
    let two = || neo4j(neo_wanted(true));
    with(&app, &mut server, two(), &["migrate"], "dev", &options).expect("second");
    assert_eq!((server.history.len(), server.indexes.len()), (2, 1));
    let (code, text) = with(&app, &mut server, two(), &["rollback"], "dev", &options).expect("asked");
    assert_eq!(code, 3, "{text}");
    let words = ["rollback", "--approve", digest(&text)];
    with(&app, &mut server, two(), &words, "dev", &options).expect("rolled back");
    assert_eq!((server.history.len(), server.indexes.len(), server.rules.len()), (1, 0, 2));
}

#[test]
fn a_start_applies_with_the_flag_and_with_the_key() {
    let at_start = Options { at_start: true, ..Options::default() };
    for (words, options) in [(&["start", "--migrate"][..], Options::default()), (&["start"][..], at_start)] {
        let app = App::new();
        let mut server = Server::default();
        with(&app, &mut server, mongo(wanted()), &["generate"], "dev", &Options::default()).expect("written");
        let (code, text) = with(&app, &mut server, mongo(wanted()), words, "release", &options).expect("applied");
        assert_eq!((code, server.history.len(), server.indexes.len()), (0, 1, 2), "{text}");

        let app = App::new();
        let mut server = Graph::default();
        let database = || neo4j(neo_wanted(false));
        with(&app, &mut server, database(), &["generate"], "dev", &Options::default()).expect("written");
        let (code, text) = with(&app, &mut server, database(), words, "release", &options).expect("applied");
        assert_eq!((code, server.history.len(), server.rules.len()), (0, 1, 2), "{text}");
    }
}

/// The indexes of the models, and one made by hand.
fn with_hand(fields: &str, unique: &str) -> Server {
    let mut server = Server { collection: true, ..Server::default() };
    let made = [("orders_id_pkey", "id:1", "true"), ("orders_tenant_code_key", "tenant:1,code:1", "true")];
    for (name, fields, unique) in made.into_iter().chain([("by_hand", fields, unique)]) {
        let row = [name, fields, unique, "", ""].map(str::to_owned).into();
        server.indexes.insert(name.to_owned(), row);
    }
    server
}

#[test]
fn a_takeover_keeps_what_was_made_by_hand_and_the_next_run_is_quiet() {
    let app = App::new();
    let mut server = with_hand("code:1", "true");
    let (code, text) = migrate(&app, &mut server).expect("taken over");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Made by hand") && text.contains("orders: code:1"), "{text}");
    // A history exists now: the kept rule is not drift and is never planned.
    let (code, text) = words(&app, &mut server, &["generate"]).expect("quiet");
    assert!(code == 0 && !text.contains("Generated"), "{text}");
    let (code, text) = migrate(&app, &mut server).expect("quiet");
    assert_eq!(code, 0, "{text}");
    assert!(server.indexes.contains_key("by_hand"));
}

#[test]
fn a_hand_made_index_under_a_name_of_the_models_is_never_replaced() {
    // The same keys as the rule of the models, but not unique.
    let mut server = with_hand("tenant:1,code:1", "false");
    server.indexes.remove("orders_tenant_code_key");
    let answer = migrate(&App::new(), &mut server);
    assert!(matches!(answer, Err(Error::Plan(_))), "{answer:?}");
    assert!(server.history.is_empty() && server.indexes.contains_key("by_hand"));
}

#[test]
fn a_kept_index_that_the_models_get_later_is_named_and_not_called_drift() {
    let app = App::new();
    let mut server = with_hand("status:1", "false");
    migrate(&app, &mut server).expect("kept");
    let answer = with(&app, &mut server, mongo(mongo_with_status()), &["generate"], "dev", &Options::default());
    assert!(matches!(&answer, Err(Error::Plan(text)) if text.contains("by hand")), "{answer:?}");
}

#[test]
fn neo4j_keeps_the_index_of_a_label_without_drift() {
    let app = App::new();
    let mut server = Graph::default();
    server.rules.insert("orders_id_unique".into(), "id".into());
    server.rules.insert("orders_code_unique".into(), "code".into());
    server.indexes.insert("by_hand".into(), "status".into());
    graph(&app, &mut server).expect("kept");
    assert_eq!(server.kept, BTreeSet::from([("orders".to_owned(), "index:status".to_owned())]));
    graph(&app, &mut server).expect("quiet");
    // No model has the label any more: only the kept index is left of it.
    let gone = neo4j(Snapshot::new());
    let (code, text) = with(&app, &mut server, gone, &["generate"], "dev", &Options::default()).unwrap_or_default();
    assert!(!text.contains("drift"), "{code} {text}");
    assert!(server.indexes.contains_key("by_hand"));
}
