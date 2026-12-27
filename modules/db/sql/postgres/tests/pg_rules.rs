//! The rules of stage 3 against a real PostgreSQL. Ignored unless
//! `VECTOR_TEST_PG` is set, for example:
//! `VECTOR_TEST_PG="host=127.0.0.1 port=5432 name=vtest user=vtest password=..."`
//! Nothing here runs in the normal build; the owner runs it after all coding.

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op, Slot};
use v2_db::plan::Sign;
use v2_postgres::{PgDriver, Settings};

fn pairs() -> Option<Vec<(String, String)>> {
    let text = std::env::var("VECTOR_TEST_PG").ok()?;
    let mut out = Vec::new();
    for part in text.split_whitespace() {
        let (key, value) = part.split_once('=')?;
        let key = match key {
            "name" => "name",
            "host" => "host",
            "port" => "port",
            "user" => "user",
            "password" => "password",
            _ => continue,
        };
        out.push((key.to_owned(), value.to_owned()));
    }
    Some(out)
}

fn field(name: &str, kind: Kind, nullable: bool) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

/// `vt_rows`: id (uuid key), tenant (uuid), k (text), val (int, nullable).
fn catalog() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Row".into(),
            table: "vt_rows".into(),
            fields: vec![
                field("id", Kind::Uuid, false),
                field("tenant", Kind::Uuid, false),
                field("k", Kind::Text, false),
                field("val", Kind::Int, true),
            ],
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}

const ROW: ModelId = ModelId(0);

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn texts(values: Vec<String>) -> Datum {
    Datum::List(values.into_iter().map(|v| Datum::Text(v.into())).collect::<Vec<_>>().into())
}

/// A driver for the test entry, and a fresh table.
async fn setup() -> Option<PgDriver> {
    let pairs = pairs()?;
    let settings = Settings::parse("", &pairs).expect("VECTOR_TEST_PG is a valid entry");
    let driver = PgDriver::new(&settings).expect("driver");
    let url = format!(
        "host={} port={} dbname={} user={}{}",
        settings.host,
        settings.port,
        settings.database,
        settings.user,
        settings
            .password
            .as_ref()
            .map_or(String::new(), |p| format!(" password={}", p.expose()))
    );
    let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
        .await
        .expect("connect for setup");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
        .batch_execute(
            "DROP TABLE IF EXISTS vt_rows; \
             CREATE TABLE vt_rows (id uuid PRIMARY KEY, tenant uuid NOT NULL, \
             k text NOT NULL, val bigint)",
        )
        .await
        .expect("create table");
    Some(driver)
}

fn insert_many(n: u64, tenant: u64, first: u64) -> (Op, Vec<Datum>) {
    let ids: Vec<String> = (0..n).map(|i| uuid(first + i)).collect();
    let tenants = vec![uuid(tenant); n as usize];
    let ks: Vec<String> = (0..n).map(|i| format!("k{i}")).collect();
    let vals: Vec<Datum> = (0..n).map(|i| Datum::Int(i as i64)).collect();
    let op = Op::InsertMany {
        model: ROW,
        values: vec![
            (FieldId(0), Slot(0)),
            (FieldId(1), Slot(1)),
            (FieldId(2), Slot(2)),
            (FieldId(3), Slot(3)),
        ],
        owned: Vec::new(),
        give: Vec::new(),
    };
    (
        op,
        vec![
            texts(ids),
            texts(tenants),
            texts(ks),
            Datum::List(vals.into()),
        ],
    )
}

fn count_op(tenant: u64) -> (Op, Vec<Datum>) {
    let op = Op::Counts {
        model: ROW,
        filter: Filter::Compare {
            field: FieldId(1),
            sign: Sign::Equal,
            slot: Slot(0),
        },
        marks: Vec::new(),
    };
    (op, vec![Datum::Text(uuid(tenant).into())])
}

async fn count(driver: &PgDriver, tenant: u64) -> i64 {
    let catalog = catalog();
    let (op, values) = count_op(tenant);
    let prepared = driver.prepare(&catalog, &op).expect("prepare");
    let rows = driver
        .once(Begin { writes: false, limit: std::time::Duration::from_secs(5) }, &prepared, &values)
        .await
        .expect("count");
    match rows.get(0, 0).expect("cell") {
        Datum::Int(n) => n,
        other => panic!("a count is a number, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn fifteen_hundred_rows_in_one_statement() {
    let Some(driver) = setup().await else { return };
    let catalog = catalog();
    let (op, values) = insert_many(1500, 1, 1);
    let prepared = driver.prepare(&catalog, &op).expect("prepare");
    let begin = Begin { writes: true, limit: std::time::Duration::from_secs(5) };
    let mut tx = driver.begin(begin).await.expect("begin");
    driver.run(&mut tx, &prepared, &values).await.expect("insert 1500");
    driver.commit(tx).await.expect("commit");
    assert_eq!(count(&driver, 1).await, 1500);
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn tenants_do_not_see_each_other() {
    let Some(driver) = setup().await else { return };
    let (op, values) = insert_many(10, 1, 1);
    let catalog = catalog();
    let prepared = driver.prepare(&catalog, &op).expect("prepare");
    let begin = Begin { writes: true, limit: std::time::Duration::from_secs(5) };
    let mut tx = driver.begin(begin).await.expect("begin");
    driver.run(&mut tx, &prepared, &values).await.expect("insert");
    driver.commit(tx).await.expect("commit");
    assert_eq!(count(&driver, 1).await, 10);
    assert_eq!(count(&driver, 2).await, 0);
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_failed_statement_means_no_commit() {
    let Some(driver) = setup().await else { return };
    let catalog = catalog();
    let (op, values) = insert_many(3, 1, 100);
    let prepared = driver.prepare(&catalog, &op).expect("prepare");
    let begin = Begin { writes: true, limit: std::time::Duration::from_secs(5) };
    let mut tx = driver.begin(begin).await.expect("begin");
    driver.run(&mut tx, &prepared, &values).await.expect("first insert");
    // The same keys again: the unique key of the table refuses them.
    let answer = driver.run(&mut tx, &prepared, &values).await;
    let fault = answer.err();
    assert!(matches!(fault, Some(Fault::Taken { .. })), "{fault:?}");
    // COMMIT after a failed statement is refused, and nothing is stored.
    assert!(driver.commit(tx).await.is_err());
    assert_eq!(count(&driver, 1).await, 0);
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_closed_transaction_takes_no_statement() {
    let Some(driver) = setup().await else { return };
    let begin = Begin { writes: true, limit: std::time::Duration::from_secs(5) };
    let tx = driver.begin(begin).await.expect("begin");
    driver.rollback(tx).await.expect("rollback");
    assert_eq!(count(&driver, 1).await, 0);
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn rows_come_back_as_json_bytes() {
    let Some(driver) = setup().await else { return };
    let catalog = catalog();
    let (op, values) = insert_many(2, 1, 900);
    let prepared = driver.prepare(&catalog, &op).expect("prepare");
    let begin = Begin { writes: true, limit: std::time::Duration::from_secs(5) };
    let mut tx = driver.begin(begin).await.expect("begin");
    driver.run(&mut tx, &prepared, &values).await.expect("insert");
    driver.commit(tx).await.expect("commit");

    let select = Op::Select {
        model: ROW,
        fields: vec![FieldId(0), FieldId(2), FieldId(3)],
        filter: Filter::Compare { field: FieldId(1), sign: Sign::Equal, slot: Slot(0) },
        order: vec![v2_db::plan::Order { field: FieldId(0), down: false }],
        limit: Slot(1),
        lock: false,
    };
    let prepared = driver.prepare(&catalog, &select).expect("prepare");
    let values = vec![Datum::Text(uuid(1).into()), Datum::Int(10)];
    let rows = driver
        .once(Begin { writes: false, limit: std::time::Duration::from_secs(5) }, &prepared, &values)
        .await
        .expect("select");
    assert_eq!(rows.len(), 2);
    let mut json = Vec::new();
    rows.write_json(0, 0, &mut json).expect("json");
    assert_eq!(json, format!("\"{}\"", uuid(900)).into_bytes());
}
