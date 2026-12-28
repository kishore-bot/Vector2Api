//! `lock=` against a real PostgreSQL. Two `Db` with pools of their own stand for
//! two processes. Ignored unless `VECTOR_TEST_PG` is set.

use std::sync::Arc;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::failure::Failure;
use v2_db::lock::lock_key;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::Op;
use v2_db::plan::{Answer, Cond, Math, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_postgres::PgDriver;

const TASK: ModelId = ModelId(0);
/// Reads `n` and writes `n + 1`: without a lock, two at once lose one.
const UP: usize = 0;
const READ: usize = 1;

type Base = Arc<Db<PgDriver, NoPause>>;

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

fn catalog(of: &str) -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Task".into(),
            table: format!("l_{of}_task").into(),
            fields: vec![field("id", Kind::Int), field("tenant", Kind::Text), field("n", Kind::Int)],
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}

fn plans() -> Vec<Plan> {
    let id = || Value::Arg { arg: 0, path: Vec::new() };
    let get = || Step::Get { model: TASK, key: id(), wheres: Vec::new(), lock: false };
    let more = Value::Math {
        op: Math::Add,
        left: Box::new(Value::Row { step: StepId(0), field: FieldId(2) }),
        right: Box::new(Value::Const(Datum::Int(1))),
    };
    let change = Step::Change {
        model: TASK,
        wheres: vec![Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: id() }],
        set: vec![(FieldId(2), more)],
    };
    let row = Answer::Rows { step: StepId(0), fields: vec![("n".into(), FieldId(2))] };
    vec![
        Plan { name: "up".into(), steps: vec![get(), change], answer: Answer::Nothing },
        Plan { name: "read".into(), steps: vec![get()], answer: row },
    ]
}

fn driver(pool: usize) -> Option<PgDriver> {
    driver_with(pool, &[])
}

fn driver_with(pool: usize, more: &[(&str, &str)]) -> Option<PgDriver> {
    let text = std::env::var("VECTOR_TEST_PG").ok()?;
    let mut pairs: Vec<(String, String)> = text
        .split_whitespace()
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    pairs.push(("tls".into(), "off".into()));
    pairs.push(("pool".into(), pool.to_string()));
    pairs.extend(more.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())));
    Some(PgDriver::open("", &pairs).expect("settings"))
}

async fn raw_run(driver: &PgDriver, catalog: &Catalog, text: &str) {
    let op = Op::Fixed { sql: text.into(), params: Vec::new(), columns: 0, writes: true };
    let prepared = driver.prepare(catalog, &op).expect("prepare");
    let begin = Begin { writes: true, limit: Duration::from_secs(5) };
    let mut tx = driver.begin(begin).await.expect("begin");
    driver.run(&mut tx, &prepared, &[]).await.expect("runs");
    driver.commit(tx).await.expect("commit");
}

/// A new table with the task 1 of tenant `a`, and one "process" for each limit.
async fn setup<const N: usize>(of: &str, limits: [Duration; N]) -> Option<[Base; N]> {
    let raw = driver(2)?;
    let catalog = catalog(of);
    raw_run(&raw, &catalog, &format!("DROP TABLE IF EXISTS l_{of}_task")).await;
    let table = format!(
        "CREATE TABLE l_{of}_task (id bigint CONSTRAINT l_{of}_task_id_pkey PRIMARY KEY, \
         tenant text NOT NULL, n bigint NOT NULL)"
    );
    raw_run(&raw, &catalog, &table).await;
    raw_run(&raw, &catalog, &format!("INSERT INTO l_{of}_task VALUES (1, 'a', 0)")).await;
    Some(limits.map(|statement| {
        let limits = Limits { statement, ..Limits::default() };
        let db = Db::new(driver(5).expect("set"), NoPause, catalog.clone(), &plans(), limits);
        Arc::new(db.expect("opens"))
    }))
}

async fn run(db: &Base, plan: usize, tx: Option<u64>) -> Result<String, Failure> {
    let tenant = Some(Datum::Text("a".into()));
    match db.run(plan, tx, tenant, 1_000_000, &[Datum::Int(1)], true).await? {
        Out::Json(bytes) => Ok(String::from_utf8(bytes).expect("utf-8")),
        Out::Cells(cell) => Ok(format!("{cell:?}")),
    }
}

/// One command: its transaction with the lock, one more, the commit.
async fn command(db: &Base, key: i64) -> Result<(), Failure> {
    let tx = db.begin_locked(key).await?;
    let done = run(db, UP, Some(tx)).await;
    let ended = db.end(tx, done.is_ok()).await;
    done.and(ended)
}

/// A transaction that holds the lock: its first statement has run.
async fn holds(db: &Base, key: i64) -> u64 {
    let tx = db.begin_locked(key).await.expect("begin");
    run(db, READ, Some(tx)).await.expect("takes the lock");
    tx
}

async fn value(db: &Base) -> String {
    run(db, READ, None).await.expect("read")
}

async fn pause() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

const LONG: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn commands_of_two_processes_lose_no_count() {
    let Some([one, two]) = setup("count", [LONG, LONG]).await else { return };
    let key = lock_key("count", Some("a"));
    let all: Vec<_> = (0..200)
        .map(|number| {
            let db = Arc::clone(if number % 2 == 0 { &one } else { &two });
            tokio::spawn(async move { command(&db, key).await })
        })
        .collect();
    for each in all {
        each.await.expect("joins").expect("the command");
    }
    assert_eq!(value(&one).await, r#"{"n":200}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn one_flush_serves_many_and_the_disk_way_flushes_nothing() {
    let Some([early]) = setup("flush", [LONG]).await else { return };
    let disk = driver_with(5, &[("lock_commit", "disk")]).expect("set");
    let disk = Arc::new(Db::new(disk, NoPause, catalog("flush"), &plans(), Limits::default()).expect("opens"));
    let key = lock_key("flush", Some("a"));
    for db in [&early, &disk] {
        let all: Vec<_> = (0..32)
            .map(|_| {
                let db = Arc::clone(db);
                tokio::spawn(async move { command(&db, key).await })
            })
            .collect();
        for each in all {
            each.await.expect("joins").expect("the command");
        }
    }
    assert_eq!(value(&early).await, r#"{"n":64}"#);
    let flushes = early.flushes();
    println!("{flushes} flushes for 32 commands");
    assert!(flushes > 0 && flushes < 32, "{flushes}");
    assert_eq!(disk.flushes(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn another_lock_and_other_requests_do_not_wait_for_fifty_waiters() {
    let Some([one, two]) = setup("many", [LONG, LONG]).await else { return };
    let (key, other) = (lock_key("many", Some("a")), lock_key("many", Some("b")));
    let held = holds(&one, key).await;
    let waiters: Vec<_> = (0..50)
        .map(|_| {
            let db = Arc::clone(&two);
            tokio::spawn(async move { command(&db, key).await })
        })
        .collect();
    pause().await;
    assert!(waiters.iter().all(|one| !one.is_finished()), "they all wait");
    // A pool of 5 with 50 waiters: a read and another tenant still get one.
    let quick = async {
        value(&two).await;
        let tx = holds(&two, other).await;
        two.end(tx, true).await.expect("commit");
    };
    tokio::time::timeout(Duration::from_secs(2), quick).await.expect("no wait");
    assert_eq!(two.open_transactions(), 2, "two places for one lock");
    one.end(held, true).await.expect("commit");
    for each in waiters {
        each.await.expect("joins").expect("its turn");
    }
    assert_eq!(value(&one).await, r#"{"n":50}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_caller_that_leaves_gives_its_place_back() {
    let Some([one]) = setup("leave", [LONG]).await else { return };
    let key = lock_key("leave", Some("a"));
    let (first, second) = (holds(&one, key).await, one.begin_locked(key).await.expect("the next one"));
    let waiting = tokio::spawn({
        let db = Arc::clone(&one);
        async move { command(&db, key).await }
    });
    pause().await;
    waiting.abort();
    assert!(waiting.await.is_err(), "it left");
    one.end(second, false).await.expect("rollback");
    one.end(first, true).await.expect("commit");
    tokio::time::timeout(Duration::from_secs(2), command(&one, key)).await.expect("free").expect("runs");
    assert_eq!(value(&one).await, r#"{"n":1}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_wait_ends_at_the_time_limit_and_nothing_runs() {
    let short = Duration::from_millis(400);
    let Some([one, two]) = setup("limit", [LONG, short]).await else { return };
    let key = lock_key("limit", Some("a"));
    let held = holds(&one, key).await;
    // In the database: the lock goes in one trip with the first statement, a read.
    let waited = command(&two, key).await;
    assert!(matches!(waited, Err(Failure::Fault(Fault::TooSlow))), "{waited:?}");
    // In the line of the process: the two places are taken.
    let places = (two.begin_locked(key).await.expect("one"), two.begin_locked(key).await.expect("two"));
    let waited = command(&two, key).await;
    assert!(matches!(waited, Err(Failure::Fault(Fault::Unavailable(_)))), "{waited:?}");
    two.end(places.0, false).await.expect("rollback");
    two.end(places.1, false).await.expect("rollback");
    one.end(held, true).await.expect("commit");
    assert_eq!(value(&one).await, r#"{"n":0}"#);
    command(&two, key).await.expect("free again");
    assert_eq!(value(&one).await, r#"{"n":1}"#);
}
