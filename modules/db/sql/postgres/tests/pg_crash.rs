//! A writer for the crash test `crash.sh`: it counts under `lock=` and writes
//! down each number that was confirmed, until the server is killed under it.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::{Begin, Driver, Rows};
use v2_db::failure::Failure;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::Op;
use v2_db::plan::{Answer, Cond, Math, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_db::rules::Rights;
use v2_postgres::PgDriver;

const TASK: ModelId = ModelId(0);
const KEY: i64 = 86;

type Base = Arc<Db<PgDriver, NoPause>>;
type Told = Arc<Mutex<std::fs::File>>;

fn catalog() -> Catalog {
    let field = |name: &str, kind| Field {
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
    };
    Catalog {
        models: vec![Model {
            name: "Task".into(),
            table: "crash_task".into(),
            fields: vec![field("id", Kind::Int), field("n", Kind::Int)],
            key: FieldId(0),
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}

/// Counts up by one and answers the new number.
fn up() -> Plan {
    let id = || Value::Arg { arg: 0, path: Vec::new() };
    let get = || Step::Get { model: TASK, key: id(), wheres: Vec::new(), lock: false };
    let more = Value::Math {
        op: Math::Add,
        left: Box::new(Value::Row { step: StepId(0), field: FieldId(1) }),
        right: Box::new(Value::Const(Datum::Int(1))),
    };
    let change = Step::Change {
        model: TASK,
        wheres: vec![Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: id() }],
        set: vec![(FieldId(1), more)],
    };
    let answer = Answer::Rows { step: StepId(2), fields: vec![("n".into(), FieldId(1))] };
    Plan { name: "up".into(), steps: vec![get(), change, get()], answer }
}

fn driver() -> PgDriver {
    let text = std::env::var("VECTOR_TEST_PG").expect("settings");
    let mut pairs: Vec<(String, String)> = text
        .split_whitespace()
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    pairs.push(("tls".into(), "off".into()));
    pairs.push(("pool".into(), "10".into()));
    PgDriver::open("", &pairs).expect("opens")
}

fn write_down(told: &Told, out: &Out) {
    let text = match out {
        Out::Json(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Out::Cells(cell) => format!("{cell:?}"),
    };
    let number: String = text.chars().filter(char::is_ascii_digit).collect();
    writeln!(told.lock().expect("file"), "{number}").expect("written down");
}

/// The way of the engine or the way of Python, until the first error, or with
/// `keep` through the errors until that time.
async fn ours(db: Base, told: Told, direct: bool, keep: Option<Instant>) {
    let args = [Datum::Int(1)];
    loop {
        if keep.is_some_and(|end| Instant::now() >= end) {
            return;
        }
        let done: Result<Out, Failure> = if direct {
            db.run_routed(0, None, None, 1_000, &args, true, &Rights::Absent, false, Some(KEY)).await
        } else {
            async {
                let tx = db.begin_locked(KEY).await?;
                let out = db.run(0, Some(tx), None, 1_000, &args, true).await;
                let ended = db.end(tx, out.is_ok()).await;
                out.and_then(|out| ended.map(|()| out))
            }
            .await
        };
        match done {
            Ok(out) => write_down(&told, &out),
            Err(_) if keep.is_some() => tokio::time::sleep(Duration::from_millis(5)).await,
            Err(_) => return,
        }
    }
}

/// The control: the same early commit, and no flush before "done".
async fn without_flush(driver: Arc<PgDriver>, told: Told) {
    let fixed = |sql: &str, columns, writes| {
        let op = Op::Fixed { sql: sql.into(), params: Vec::new(), columns, writes };
        driver.prepare(&Catalog::default(), &op).expect("prepare")
    };
    let off = fixed("SET LOCAL synchronous_commit = off", 0, true);
    let count = fixed("UPDATE crash_task SET n = n + 1 RETURNING n", 1, true);
    let begin = Begin { writes: true, limit: driver.statement() };
    loop {
        let done = async {
            let mut tx = driver.begin(begin).await?;
            driver.run(&mut tx, &off, &[]).await?;
            let rows = driver.run(&mut tx, &count, &[]).await?;
            let number = rows.get(0, 0)?;
            driver.commit(tx).await.map(|()| number)
        };
        match done.await {
            Ok(Datum::Int(number)) => writeln!(told.lock().expect("file"), "{number}").expect("written down"),
            _ => return,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "only for tests/crash.sh"]
async fn crash_writer() {
    // Also ignored when all ignored tests run: then there is nothing to do.
    let (Ok(path), Ok(way)) = (std::env::var("VECTOR_CRASH_FILE"), std::env::var("VECTOR_CRASH_WAY")) else { return };
    let told: Told = Arc::new(Mutex::new(std::fs::File::create(path).expect("file")));
    let db = Arc::new(Db::new(driver(), NoPause, catalog(), &[up()], Limits::default()).expect("opens"));
    let raw = Arc::new(driver());
    let keep = std::env::var("VECTOR_CRASH_FOR").ok().and_then(|seconds| seconds.parse().ok());
    let keep = keep.map(|seconds| Instant::now() + Duration::from_secs(seconds));
    let all: Vec<_> = (0..8)
        .map(|number| match way.as_str() {
            "control" => tokio::spawn(without_flush(Arc::clone(&raw), Arc::clone(&told))),
            _ => tokio::spawn(ours(Arc::clone(&db), Arc::clone(&told), number % 2 == 0, keep)),
        })
        .collect();
    for each in all {
        each.await.expect("joins");
    }
}
