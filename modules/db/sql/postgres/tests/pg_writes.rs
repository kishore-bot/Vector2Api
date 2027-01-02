//! Writes against a real PostgreSQL, with two connections: a locking `get` that
//! waited sees what the other transaction left, writers lose no update, and the
//! reads behind the writes of a plan see them. Ignored unless `VECTOR_TEST_PG`
//! is set (`tests/fixtures.sh` sets it).

use std::sync::Arc;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::failure::Failure;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId, OnDelete, Reference};
use v2_db::op::{Filter, Op, Owned, Slot};
use v2_db::plan::{Answer, Cond, Math, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_postgres::PgDriver;

const TASK: ModelId = ModelId(0);
const LOG: ModelId = ModelId(1);
const PARENT: ModelId = ModelId(2);
const CHILD: ModelId = ModelId(3);

/// The plans, in this order.
const LOCK: usize = 0;
const RENAME: usize = 1;
const REMOVE: usize = 2;
const COUNT_UP: usize = 3;
const REWRITE: usize = 4;
const ORPHAN: usize = 5;
const BOTH: usize = 6;
const NESTED: usize = 7;

type Base = Db<PgDriver, NoPause>;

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

fn model(name: &str, table: String, fields: Vec<Field>, deleted: Option<FieldId>) -> Model {
    Model {
        name: name.into(),
        table: table.into(),
        fields,
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

/// Tables of their own for each test, which run at the same time.
fn catalog(of: &str) -> Catalog {
    let start = || vec![field("id", Kind::Int), field("tenant", Kind::Text)];
    let mut task = start();
    task.extend([field("title", Kind::Text), field("n", Kind::Int), Field { nullable: true, ..field("gone", Kind::Time) }]);
    let mut log = start();
    log.push(field("task", Kind::Int));
    let mut child = start();
    child.push(Field {
        refers: Some(Reference { model: PARENT, on_delete: OnDelete::Restrict }),
        ..field("parent", Kind::Int)
    });
    Catalog {
        models: vec![
            model("Task", format!("w_{of}_task"), task, Some(FieldId(4))),
            model("Log", format!("w_{of}_log"), log, None),
            model("Parent", format!("w_{of}_parent"), start(), None),
            model("Child", format!("w_{of}_child"), child, None),
        ],
    }
}

fn arg(number: u16) -> Value {
    Value::Arg { arg: number, path: Vec::new() }
}

fn by_id(number: u16) -> Vec<Cond> {
    vec![Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: arg(number) }]
}

fn get(lock: bool) -> Step {
    Step::Get { model: TASK, key: arg(0), wheres: Vec::new(), lock }
}

fn one_more(of: Value) -> Value {
    Value::Math { op: Math::Add, left: Box::new(of), right: Box::new(Value::Const(Datum::Int(1))) }
}

fn row_of(step: u16) -> Answer {
    let fields = [("title", 2), ("n", 3)];
    Answer::Rows { step: StepId(step), fields: fields.map(|(name, id)| (name.into(), FieldId(id))).to_vec() }
}

fn plans() -> Vec<Plan> {
    let plan = |name: &str, steps, answer| Plan { name: name.into(), steps, answer };
    let change = |set| Step::Change { model: TASK, wheres: by_id(0), set: vec![set] };
    let add = |model, values: Vec<(u16, Value)>| Step::Add {
        model,
        values: values.into_iter().map(|(id, value)| (FieldId(id), value)).collect(),
        each: None,
    };
    let logs = Step::Count {
        model: LOG,
        wheres: vec![Cond::Compare { field: FieldId(2), sign: Sign::Equal, value: arg(0) }],
    };
    let counted = Value::Row { step: StepId(0), field: FieldId(3) };
    vec![
        plan("lock", vec![get(true)], row_of(0)),
        plan("rename", vec![change((FieldId(2), arg(1)))], Answer::Nothing),
        plan("remove", vec![Step::Remove { model: TASK, wheres: by_id(0) }], Answer::Nothing),
        plan("count_up", vec![get(true), change((FieldId(3), one_more(counted)))], Answer::Nothing),
        // arg 0: the task, arg 1: the key of the log row.
        plan(
            "rewrite",
            vec![
                change((FieldId(3), one_more(Value::Column(FieldId(3))))),
                add(LOG, vec![(0, arg(1)), (2, arg(0))]),
                get(false),
                logs,
            ],
            Answer::Object(vec![("task".into(), row_of(2)), ("logs".into(), Answer::Value(Value::Counted(StepId(3))))]),
        ),
        // arg 0: the key of the child, arg 1: its parent, arg 2: a parent that is there.
        plan("orphan", vec![add(CHILD, vec![(0, arg(0)), (2, arg(1))]), add(PARENT, vec![(0, arg(2))])], Answer::Nothing),
        // One more on the task of arg 0, then on the task of arg 1.
        plan(
            "both",
            [0, 1]
                .map(|number| Step::Change {
                    model: TASK,
                    wheres: by_id(number),
                    set: vec![(FieldId(3), one_more(Value::Column(FieldId(3))))],
                })
                .to_vec(),
            Answer::Nothing,
        ),
        // The task of arg 0, then made objects in a list: the tasks with its id, and all.
        plan(
            "nested",
            vec![get(false), Step::Count { model: TASK, wheres: by_id(0) }, Step::Count { model: TASK, wheres: Vec::new() }],
            Answer::Object(vec![
                ("task".into(), row_of(0)),
                ("counts".into(), Answer::List([1, 2].map(|step| {
                    Answer::Object(vec![("n".into(), Answer::Value(Value::Counted(StepId(step))))])
                }).to_vec())),
            ]),
        ),
    ]
}

fn driver() -> Option<PgDriver> {
    let text = std::env::var("VECTOR_TEST_PG").ok()?;
    let mut pairs: Vec<(String, String)> = text
        .split_whitespace()
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    pairs.push(("tls".into(), "off".into()));
    Some(PgDriver::open("", &pairs).expect("settings"))
}

fn begin(writes: bool) -> Begin {
    Begin { writes, limit: std::time::Duration::from_secs(5) }
}

/// Raw statements in one transaction of their own connection.
async fn sql(driver: &PgDriver, catalog: &Catalog, texts: &[String]) {
    let mut tx = driver.begin(begin(true)).await.expect("begin");
    for text in texts {
        let op = Op::Fixed { sql: text.as_str().into(), params: Vec::new(), columns: 0, writes: true };
        let prepared = driver.prepare(catalog, &op).expect("prepare");
        driver.run(&mut tx, &prepared, &[]).await.expect("runs");
    }
    driver.commit(tx).await.expect("commit");
}

/// The database with its tables and the tasks 1 and 2 of tenant `a`.
async fn setup(of: &str) -> Option<(Arc<Base>, PgDriver, Catalog)> {
    let raw = driver()?;
    let catalog = catalog(of);
    let columns = [
        ("task", "title text NOT NULL, n bigint NOT NULL, gone timestamptz"),
        ("log", "task bigint NOT NULL"),
        ("parent", ""),
        ("child", "parent bigint NOT NULL"),
    ];
    let mut texts = Vec::new();
    for (table, more) in columns {
        let comma = if more.is_empty() { "" } else { ", " };
        texts.push(format!("DROP TABLE IF EXISTS w_{of}_{table}"));
        // The key has the name that the migration gives it.
        let key = format!("id bigint CONSTRAINT w_{of}_{table}_id_pkey PRIMARY KEY");
        texts.push(format!("CREATE TABLE w_{of}_{table} ({key}, tenant text NOT NULL{comma}{more})"));
    }
    texts.push(format!("INSERT INTO w_{of}_task VALUES (1, 'a', 'old', 0, NULL), (2, 'a', 'old', 0, NULL)"));
    texts.push(format!("INSERT INTO w_{of}_parent VALUES (1, 'a')"));
    sql(&raw, &catalog, &texts).await;
    let db = Db::new(driver()?, NoPause, catalog.clone(), &plans(), Limits::default()).expect("opens");
    Some((Arc::new(db), raw, catalog))
}

async fn run(db: &Base, plan: usize, tx: Option<u64>, args: &[Datum]) -> Result<String, Failure> {
    match db.run(plan, tx, Some(Datum::Text("a".into())), 1_000_000, args, true).await? {
        Out::Json(bytes) => Ok(String::from_utf8(bytes).expect("utf-8")),
        Out::Cells(cell) => Ok(format!("{cell:?}")),
    }
}

/// Waits until a statement on `table` waits for a lock.
async fn waits(raw: &PgDriver, catalog: &Catalog, table: &str) {
    let text = format!(
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
         AND wait_event_type = 'Lock' AND query LIKE '%{table}%'"
    );
    let op = Op::Fixed { sql: text.as_str().into(), params: Vec::new(), columns: 1, writes: false };
    let prepared = raw.prepare(catalog, &op).expect("prepare");
    for _ in 0..400 {
        let rows = raw.once(begin(false), &prepared, &[]).await.expect("activity");
        if matches!(rows.get(0, 0), Ok(Datum::Int(n)) if n > 0) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("nothing waited for the lock");
}

/// What a locking `get` answers that waited while `change` was not committed yet.
async fn behind(of: &str, change: &str) -> Option<Result<String, Failure>> {
    let (db, raw, catalog) = setup(of).await?;
    let mut first = raw.begin(begin(true)).await.expect("begin");
    let text = change.replace("TASK", &format!("w_{of}_task"));
    let op = Op::Fixed { sql: text.as_str().into(), params: Vec::new(), columns: 0, writes: true };
    let prepared = raw.prepare(&catalog, &op).expect("prepare");
    raw.run(&mut first, &prepared, &[]).await.expect("the first writer");
    let second = tokio::spawn({
        let db = Arc::clone(&db);
        async move { run(&db, LOCK, None, &[Datum::Int(1)]).await }
    });
    waits(&raw, &catalog, &format!("w_{of}_task")).await;
    assert!(!second.is_finished(), "the second transaction waits");
    raw.commit(first).await.expect("commit");
    Some(second.await.expect("joins"))
}

fn not_found(answer: &Result<String, Failure>) -> bool {
    // A link to nothing also names its field.
    let refused = match answer {
        Err(Failure::Marked(inner, _)) => &**inner,
        Err(other) => other,
        Ok(_) => return false,
    };
    matches!(refused, Failure::Refused(refusal) if &*refusal.code == "E_NOT_FOUND")
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_waiting_lock_reads_the_new_values() {
    let Some(answer) = behind("values", "UPDATE TASK SET title = 'new', n = 5 WHERE id = 1").await else { return };
    assert_eq!(answer.expect("found"), r#"{"title":"new","n":5}"#);
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_waiting_lock_does_not_find_a_removed_row() {
    let Some(answer) = behind("removed", "DELETE FROM TASK WHERE id = 1").await else { return };
    assert!(not_found(&answer), "{answer:?}");
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_waiting_lock_does_not_find_a_row_of_another_tenant() {
    let Some(answer) = behind("moved", "UPDATE TASK SET tenant = 'b' WHERE id = 1").await else { return };
    assert!(not_found(&answer), "{answer:?}");
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_waiting_lock_does_not_find_a_row_marked_deleted() {
    let Some(answer) = behind("marked", "UPDATE TASK SET gone = now() WHERE id = 1").await else { return };
    assert!(not_found(&answer), "{answer:?}");
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_list_of_made_objects_is_written_behind_its_get() {
    let Some((db, _, _)) = setup("nested").await else { return };
    let answer = run(&db, NESTED, None, &[Datum::Int(1)]).await.expect("runs");
    assert_eq!(answer, r#"{"task":{"title":"old","n":0},"counts":[{"n":1},{"n":2}]}"#);
    let missing = run(&db, NESTED, None, &[Datum::Int(9)]).await;
    assert!(not_found(&missing), "{missing:?}");
}

/// Two calls in open transactions of the engine: the second sees the first one.
#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_lock_behind_a_write_of_the_engine_sees_it() {
    let Some((db, raw, catalog)) = setup("engine").await else { return };
    let first = db.begin(true).await.expect("begin");
    run(&db, RENAME, Some(first), &[Datum::Int(1), Datum::Text("first".into())]).await.expect("rename");
    let second = tokio::spawn({
        let db = Arc::clone(&db);
        async move { run(&db, LOCK, None, &[Datum::Int(1)]).await }
    });
    waits(&raw, &catalog, "w_engine_task").await;
    db.end(first, true).await.expect("commit");
    assert_eq!(second.await.expect("joins").expect("found"), r#"{"title":"first","n":0}"#);
    run(&db, REMOVE, None, &[Datum::Int(1)]).await.expect("remove");
    assert!(not_found(&run(&db, LOCK, None, &[Datum::Int(1)]).await));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs VECTOR_TEST_PG"]
async fn writers_at_once_lose_no_update() {
    let Some((db, _raw, _catalog)) = setup("many").await else { return };
    let writers: Vec<_> = (0..20_i64)
        .map(|number| {
            let db = Arc::clone(&db);
            tokio::spawn(async move {
                run(&db, COUNT_UP, None, &[Datum::Int(1)]).await.expect("count up");
                run(&db, REWRITE, None, &[Datum::Int(1), Datum::Int(100 + number)]).await.expect("rewrite")
            })
        })
        .collect();
    let mut answers = Vec::new();
    for writer in writers {
        answers.push(writer.await.expect("joins"));
    }
    assert_eq!(run(&db, LOCK, None, &[Datum::Int(1)]).await.expect("found"), r#"{"title":"old","n":40}"#);
    // Each answer has its own writes: no two saw the same number of log rows.
    let mut logs: Vec<i64> = answers
        .iter()
        .map(|answer| answer.rsplit_once(r#""logs":"#).expect("logs").1.trim_end_matches('}').parse().expect("number"))
        .collect();
    logs.sort_unstable();
    assert_eq!(logs, (1..=20).collect::<Vec<_>>());
}

/// A call that PostgreSQL ends as the victim of a deadlock starts again, and its
/// writes are there once.
#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_contended_run_starts_again() {
    let Some((db, raw, catalog)) = setup("circle").await else { return };
    let add = |id: i64| {
        let text = format!("UPDATE w_circle_task SET n = n + 10 WHERE id = {id}");
        Op::Fixed { sql: text.as_str().into(), params: Vec::new(), columns: 0, writes: true }
    };
    let second_row = raw.prepare(&catalog, &add(2)).expect("prepare");
    let first_row = raw.prepare(&catalog, &add(1)).expect("prepare");
    let mut other = raw.begin(begin(true)).await.expect("begin");
    raw.run(&mut other, &second_row, &[]).await.expect("holds row 2");
    let call = tokio::spawn({
        let db = Arc::clone(&db);
        async move { run(&db, BOTH, None, &[Datum::Int(1), Datum::Int(2)]).await }
    });
    // The call holds row 1 and waits for row 2. It waited first, so it is the one
    // that finds the circle and is ended.
    waits(&raw, &catalog, "w_circle_task").await;
    raw.run(&mut other, &first_row, &[]).await.expect("row 1, once the call gave it back");
    raw.commit(other).await.expect("commit");
    call.await.expect("joins").expect("the second run");
    for id in [1, 2] {
        let row = run(&db, LOCK, None, &[Datum::Int(id)]).await.expect("found");
        assert_eq!(row, r#"{"title":"old","n":11}"#);
    }
}

/// The first statement finds no owner and the second breaks a unique rule, in
/// one trip: the first one answers.
#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn the_first_refusal_of_a_trip_is_the_answer() {
    let Some((db, _raw, _catalog)) = setup("order").await else { return };
    let answer = run(&db, ORPHAN, None, &[Datum::Int(7), Datum::Int(99), Datum::Int(1)]).await;
    assert!(not_found(&answer), "{answer:?}");
    let answer = run(&db, ORPHAN, None, &[Datum::Int(7), Datum::Int(1), Datum::Int(1)]).await;
    // With the owner there, the unique rule of the second statement answers.
    let Err(Failure::Marked(inner, marks)) = &answer else { panic!("{answer:?}") };
    assert!(matches!(&**inner, Failure::Refused(refusal) if &*refusal.code == "E_CONFLICT"), "{answer:?}");
    // It names the field, so that a client can mark its input.
    assert!(!marks.is_empty() && marks.iter().all(|mark| mark.rule == "unique"), "{marks:?}");
    // Nothing of either run was kept.
    run(&db, ORPHAN, None, &[Datum::Int(7), Datum::Int(1), Datum::Int(2)]).await.expect("free");
}

/// Rows with an owner: the server makes their plan five times and then keeps it, the
/// parent of another tenant is refused with the kept plan too, and no rows are no work.
#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn the_plan_of_many_rows_with_an_owner_is_kept() {
    let Some((_db, raw, catalog)) = setup("kept").await else { return };
    sql(&raw, &catalog, &["INSERT INTO w_kept_parent SELECT n, 'a' FROM generate_series(10, 2000) n".into(),
        "INSERT INTO w_kept_parent VALUES (5, 'b')".into(), "ANALYZE w_kept_parent".into()]).await;
    let same = Filter::Compare { field: FieldId(1), sign: Sign::Equal, slot: Slot(3) };
    let op = Op::InsertMany {
        model: CHILD,
        values: vec![(FieldId(0), Slot(0)), (FieldId(1), Slot(1)), (FieldId(2), Slot(2))],
        owned: vec![Owned {
            model: PARENT,
            field: FieldId(2),
            filter: Filter::All(vec![same, Filter::In { field: FieldId(0), slot: Slot(2) }]),
        }],
        give: Vec::new(),
    };
    let add = raw.prepare(&catalog, &op).expect("prepare");
    let rows = |ids: &[i64], parent: i64| {
        let list = |items: Vec<Datum>| Datum::List(items.into());
        [list(ids.iter().map(|id| Datum::Int(*id)).collect()), list(ids.iter().map(|_| Datum::Text("a".into())).collect()),
            list(ids.iter().map(|_| Datum::Int(parent)).collect()), Datum::Text("a".into())]
    };
    let mut tx = raw.begin(begin(true)).await.expect("begin");
    for round in 0..9_i64 {
        raw.run(&mut tx, &add, &rows(&[round * 2, round * 2 + 1], 1)).await.expect("adds");
    }
    let asked = |text: &str| Op::Fixed { sql: text.into(), params: Vec::new(), columns: 2, writes: false };
    let plans = "SELECT generic_plans, custom_plans FROM pg_prepared_statements WHERE statement LIKE 'INSERT INTO \"w_kept_child\"%'";
    let found = raw.run(&mut tx, &raw.prepare(&catalog, &asked(plans)).expect("prepare"), &[]).await.expect("plans");
    assert_eq!((found.get(0, 0), found.get(0, 1)), (Ok(Datum::Int(4)), Ok(Datum::Int(5))));
    assert_eq!(raw.run(&mut tx, &add, &rows(&[], 1)).await.expect("no rows").count(), 0);
    let all = "SELECT count(*), sum(parent)::bigint FROM w_kept_child";
    let found = raw.run(&mut tx, &raw.prepare(&catalog, &asked(all)).expect("prepare"), &[]).await.expect("count");
    assert_eq!((found.get(0, 0), found.get(0, 1)), (Ok(Datum::Int(18)), Ok(Datum::Int(18))));
    let refused = raw.run(&mut tx, &add, &rows(&[100], 5)).await;
    assert!(matches!(refused, Err(Fault::Missing { .. })), "the parent of tenant b is refused");
}
