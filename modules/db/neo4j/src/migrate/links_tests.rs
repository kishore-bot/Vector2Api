//! With a fake server: which statements run, in blocks, and what needs a yes. The
//! Cypher itself is not run here.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId, OnDelete, Reference};
use v2_migrate::{DONE, Error, Sql, WAITS, parse_words};

use super::command;

/// `missing` rows without a relationship and `old` relationships of a removed field.
#[derive(Default)]
struct State {
    missing: u64,
    old: u64,
    nowhere: u64,
    seen: Vec<String>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<State>>);

impl Sql for Fake {
    fn rows(&mut self, sql: &str, _args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        let mut state = self.0.lock().expect("the state");
        state.seen.push(sql.to_owned());
        let one = |count: u64| vec![vec![count.to_string()]];
        let out = if sql.contains("CREATE (n)-[:") {
            let block = state.missing.min(1_000);
            state.missing -= block;
            one(block)
        } else if sql.contains("DELETE r") {
            let block = state.old.min(1_000);
            state.old -= block;
            one(block)
        } else if sql.contains("RETURN r.field") {
            match state.old {
                0 => Vec::new(),
                _ if !sql.contains("(n:`tasks`)") => Vec::new(),
                count => vec![vec!["owner".into(), "people".into(), count.to_string()]],
            }
        } else if sql.contains("NOT EXISTS") && sql.contains("count(n)") {
            one(state.nowhere)
        } else if sql.contains("NOT EXISTS") {
            vec![vec!["7".into(), "99".into()]]
        } else {
            one(state.missing)
        };
        std::future::ready(Ok(out))
    }
}

fn catalog() -> Catalog {
    let field = |name: &str| Field {
        name: name.into(),
        kind: Kind::Int,
        nullable: false,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    };
    let model = |table: &str, fields: Vec<Field>| Model {
        name: table.into(),
        table: table.into(),
        fields,
        key: FieldId(0),
        tenant: None,
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    let team = Field { refers: Some(Reference { model: ModelId(1), on_delete: OnDelete::Restrict }), ..field("team_id") };
    Catalog { models: vec![model("tasks", vec![field("id"), team]), model("teams", vec![field("id")])] }
}

fn run(fake: &Fake, words: &[&str], code: i64) -> (i64, String, Vec<String>) {
    let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let parsed = parse_words(&words).expect("words");
    let given = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&given);
    let mut sql = fake.clone();
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let answer: Result<(i64, String), Error> = runtime.block_on(command(
        &mut sql,
        &catalog(),
        &parsed,
        words,
        "--flavor dev",
        |_, words| {
            *seen.borrow_mut() = words;
            async move { Ok((code, "dev: 0 applied".to_owned())) }
        },
    ));
    let (code, text) = answer.expect("answered");
    let given = given.borrow().clone();
    (code, text, given)
}

fn with(missing: u64, old: u64, nowhere: u64) -> Fake {
    Fake(Arc::new(Mutex::new(State { missing, old, nowhere, seen: Vec::new() })))
}

#[test]
fn migrate_makes_the_missing_relationships_in_blocks_and_again_without_harm() {
    let fake = with(2_500, 0, 1);
    let (code, text, _) = run(&fake, &["migrate"], DONE);
    assert_eq!(code, DONE, "{text}");
    assert!(text.contains("Made 2500 relationship(s) of tasks.team_id"), "{text}");
    assert!(text.contains("1 row(s) of tasks have a team_id that names no teams") && text.contains("7 -> 99"), "{text}");
    let blocks = fake.0.lock().expect("the state").seen.iter().filter(|sql| sql.contains("CREATE (n)")).count();
    assert_eq!(blocks, 4, "1000, 1000, 500 and the empty one");
    let (_, text, _) = run(&fake, &["migrate"], DONE);
    assert!(!text.contains("Made"), "{text}");
}

#[test]
fn a_plan_only_says_what_would_be_made() {
    let fake = with(3, 0, 0);
    let (_, text, _) = run(&fake, &["migrate", "--plan"], DONE);
    assert!(text.contains("migrate makes 3 missing relationship(s) of tasks.team_id"), "{text}");
    assert_eq!(fake.0.lock().expect("the state").missing, 3);
}

#[test]
fn old_relationships_go_only_with_the_approval() {
    let fake = with(0, 1_200, 0);
    let (code, text, _) = run(&fake, &["migrate"], DONE);
    assert_eq!(code, WAITS, "{text}");
    assert!(text.contains("1200 relationship(s) of tasks.owner to people"), "{text}");
    assert_eq!(fake.0.lock().expect("the state").old, 1_200);
    let digest = text.split_whitespace().skip_while(|word| *word != "--approve").nth(1).expect("a digest").to_owned();
    for words in [vec!["migrate".to_owned(), "--approve".into(), digest.clone()], vec!["migrate".into(), format!("--approve={digest}")]] {
        let fake = with(0, 1_200, 0);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let (code, text, given) = run(&fake, &words, DONE);
        assert_eq!((code, fake.0.lock().expect("the state").old), (DONE, 0), "{text}");
        assert_eq!(given, ["migrate"], "the migrations never see this yes");
    }
    // Another yes goes to the migrations, and nothing is removed.
    let (_, _, given) = run(&fake, &["migrate", "--approve", "other"], WAITS);
    assert_eq!(given, ["migrate", "--approve", "other"]);
    assert_eq!(fake.0.lock().expect("the state").old, 1_200);
}

#[test]
fn nothing_is_made_while_a_migration_waits_for_a_yes() {
    let fake = with(5, 0, 0);
    let (code, _, _) = run(&fake, &["migrate"], WAITS);
    assert_eq!((code, fake.0.lock().expect("the state").missing), (WAITS, 5));
}
