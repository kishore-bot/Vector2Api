//! Real `Op`s on a real database, `:memory:` and a file: the tables, the order of
//! many rows, pages over empty values, decimals, search, and what a failed or
//! dropped transaction leaves behind.

use std::sync::Arc;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, Unique};
use v2_db::op::{Filter, Op, Slot};
use v2_db::plan::{Order, Sign};

use crate::driver::SqliteDriver;
use crate::rows::SqliteRows;
use crate::settings::{Config, Target};

const ITEMS: ModelId = ModelId(0);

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

/// `items`: id (counted), tenant, name (unique, searchable), price, rank (nullable).
fn catalog() -> Catalog {
    let mut id = field("id", Kind::Int);
    id.made = Some(Made::Key);
    let mut name = field("name", Kind::Text);
    name.searchable = true;
    let mut rank = field("rank", Kind::Int);
    rank.nullable = true;
    Catalog {
        models: vec![Model {
            name: "Item".into(),
            table: "items".into(),
            fields: vec![id, field("tenant", Kind::Text), name, field("price", Kind::Decimal), rank],
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: vec![Unique { fields: vec![FieldId(2)], across_tenants: false }],
            index: Vec::new(),
        }],
    }
}

fn compare(field: u16, sign: Sign, slot: u16) -> Filter {
    Filter::Compare { field: FieldId(field), sign, slot: Slot(slot) }
}

fn mine() -> Filter {
    compare(1, Sign::Equal, 0)
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

fn list(items: Vec<Datum>) -> Datum {
    Datum::List(items.into())
}

fn open(target: Target) -> SqliteDriver {
    SqliteDriver::new(&Config {
        entry: String::new(),
        target,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    })
}

fn begin(writes: bool) -> Begin {
    Begin { writes, limit: Duration::from_secs(2) }
}

async fn write(driver: &SqliteDriver, op: &Op, values: &[Datum]) -> Result<SqliteRows, Fault> {
    let prepared = driver.prepare(&catalog(), op).expect("prepare");
    let mut tx = driver.begin(begin(true)).await?;
    let rows = driver.run(&mut tx, &prepared, values).await?;
    driver.commit(tx).await?;
    Ok(rows)
}

async fn read(driver: &SqliteDriver, op: &Op, values: &[Datum]) -> SqliteRows {
    let prepared = driver.prepare(&catalog(), op).expect("prepare");
    driver.once(begin(false), &prepared, values).await.expect("read")
}

fn add() -> Op {
    Op::InsertMany {
        model: ITEMS,
        values: (1..5).map(|id| (FieldId(id), Slot(id - 1))).collect(),
        owned: Vec::new(),
        give: vec![FieldId(0), FieldId(2)],
    }
}

/// The values of `add` for rows of tenant `t`.
fn rows(list_of: &[(&str, &str, Option<i64>)]) -> Vec<Datum> {
    vec![
        list(list_of.iter().map(|_| text("t")).collect()),
        list(list_of.iter().map(|row| text(row.0)).collect()),
        list(list_of.iter().map(|row| text(row.1)).collect()),
        list(list_of.iter().map(|row| row.2.map_or(Datum::Null, Datum::Int)).collect()),
    ]
}

fn names_of(fields: Vec<FieldId>, filter: Filter) -> Op {
    Op::Select {
        model: ITEMS,
        fields,
        filter: Filter::All(vec![mine(), filter]),
        order: vec![Order { field: FieldId(0), down: false }],
        limit: Slot(2),
        lock: false,
    }
}

fn column(rows: &SqliteRows, column: usize) -> Vec<Datum> {
    (0..rows.len()).map(|row| rows.get(row, column).expect("a cell")).collect()
}

#[tokio::test]
async fn memory_has_its_tables_and_many_rows_keep_their_order() {
    let driver = open(Target::Memory);
    let added = write(&driver, &add(), &rows(&[("c", "1", None), ("a", "2", None), ("b", "3", None)]))
        .await
        .expect("added");
    assert_eq!(column(&added, 0), vec![Datum::Int(1), Datum::Int(2), Datum::Int(3)]);
    assert_eq!(column(&added, 1), vec![text("c"), text("a"), text("b")]);
}

#[tokio::test]
async fn a_read_of_no_field_still_has_its_rows() {
    let driver = open(Target::Memory);
    write(&driver, &add(), &rows(&[("a", "9", None)])).await.expect("added");
    let op = names_of(Vec::new(), compare(3, Sign::Less, 1));
    // 9 is less than 10.5 as a number, not as a text.
    let found = read(&driver, &op, &[text("t"), text("10.50"), Datum::Int(10)]).await;
    assert_eq!((found.len(), found.count()), (1, 1));
}

#[tokio::test]
async fn a_failed_commit_keeps_the_memory_database() {
    let driver = open(Target::Memory);
    write(&driver, &add(), &rows(&[("a", "1", None)])).await.expect("added");
    let prepared = driver.prepare(&catalog(), &add()).expect("prepare");
    let mut tx = driver.begin(begin(true)).await.expect("begin");
    let taken = driver.run(&mut tx, &prepared, &rows(&[("a", "1", None)])).await;
    assert!(matches!(taken, Err(Fault::Taken { .. })));
    assert!(driver.commit(tx).await.is_err());
    let found = read(&driver, &names_of(vec![FieldId(2)], compare(1, Sign::Equal, 1)), &[text("t"), text("t"), Datum::Int(10)]).await;
    assert_eq!(column(&found, 0), vec![text("a")]);
}

#[tokio::test]
async fn a_dropped_transaction_takes_its_rows_with_it() {
    let driver = open(Target::Memory);
    let prepared = driver.prepare(&catalog(), &add()).expect("prepare");
    let mut tx = driver.begin(begin(true)).await.expect("begin");
    driver.run(&mut tx, &prepared, &rows(&[("a", "1", None)])).await.expect("added");
    drop(tx);
    let found = read(&driver, &names_of(vec![FieldId(2)], compare(1, Sign::Equal, 1)), &[text("t"), text("t"), Datum::Int(10)]).await;
    assert_eq!(found.len(), 0);
}

#[tokio::test]
async fn pages_end_with_the_empty_values() {
    let driver = open(Target::Memory);
    write(&driver, &add(), &rows(&[("a", "1", Some(2)), ("b", "1", None), ("c", "1", Some(1))]))
        .await
        .expect("added");
    let op = Op::Page {
        model: ITEMS,
        fields: vec![FieldId(2)],
        filter: mine(),
        order: vec![Order { field: FieldId(4), down: false }, Order { field: FieldId(0), down: false }],
        after: vec![Slot(1), Slot(2)],
        limit: Slot(3),
    };
    let first = read(&driver, &op, &[text("t"), Datum::Null, Datum::Null, Datum::Int(2)]).await;
    assert_eq!(column(&first, 0), vec![text("c"), text("a")]);
    let next = read(&driver, &op, &[text("t"), Datum::Int(2), Datum::Int(1), Datum::Int(2)]).await;
    assert_eq!(column(&next, 0), vec![text("b")]);
}

#[tokio::test]
async fn search_takes_the_text_of_the_client() {
    let driver = open(Target::Memory);
    write(&driver, &add(), &rows(&[("Hello, big World", "1", None)])).await.expect("added");
    let op = names_of(vec![FieldId(0)], Filter::Search { field: FieldId(2), slot: Slot(1) });
    for (wanted, found) in [("WORLD... big!", 1), ("big moon", 0), ("!!", 0), ("", 0)] {
        let rows = read(&driver, &op, &[text("t"), text(wanted), Datum::Int(10)]).await;
        assert_eq!(rows.len(), found, "{wanted}");
    }
}

#[tokio::test]
async fn many_rows_that_read_their_own_table_all_change() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let folder = std::env::temp_dir().join(format!("v2-sqlite-ops-{stamp}"));
    std::fs::create_dir_all(&folder).expect("a temp folder");
    let driver = open(Target::File(folder.join("app.db")));
    // A file gets its tables from `vector2 db`; here the test makes them.
    let lease = Arc::clone(driver.writer()).lease().await.expect("a connection");
    let made = v2_sql::create(&catalog(), &v2_sql::Sqlite).expect("create");
    lease
        .worker()
        .call(move |conn| made.iter().for_each(|one| conn.db.execute_batch(&one.sql).expect("table")))
        .await
        .expect("thread");
    drop(lease);
    write(&driver, &add(), &rows(&[("a", "1", Some(1)), ("b", "1", Some(1))])).await.expect("added");
    // rank IN (the rank of "a"): after "a" changed, "b" would no longer match.
    let op = Op::UpdateMany {
        model: ITEMS,
        filter: Filter::All(vec![
            mine(),
            Filter::InRows {
                field: FieldId(4),
                model: ITEMS,
                take: FieldId(4),
                filter: Box::new(compare(2, Sign::Equal, 3)),
            },
        ]),
        key: Slot(1),
        set: vec![(FieldId(4), Slot(2))],
        owned: Vec::new(),
        bump: None,
    };
    let values = [
        text("t"),
        list(vec![Datum::Int(1), Datum::Int(2)]),
        list(vec![Datum::Int(5), Datum::Int(5)]),
        text("a"),
    ];
    let changed = write(&driver, &op, &values).await.expect("changed");
    assert_eq!(changed.count(), 2);
    let _ = std::fs::remove_dir_all(&folder);
}

fn all_names() -> Op {
    names_of(vec![FieldId(2)], compare(1, Sign::Equal, 1))
}

const ALL: fn() -> [Datum; 3] = || [text("t"), text("t"), Datum::Int(10)];

/// There is one writer: a transaction that has not used the database does not hold it.
#[tokio::test]
async fn a_transaction_without_a_statement_holds_nobody_up() {
    let driver = open(Target::Memory);
    let idle = driver.begin(begin(true)).await.expect("begin");
    let other = tokio::time::timeout(Duration::from_millis(500), write(&driver, &add(), &rows(&[("a", "1", None)]))).await;
    other.expect("it does not wait").expect("added");
    driver.commit(idle).await.expect("nothing to commit");
    let idle = driver.begin(begin(true)).await.expect("begin");
    driver.rollback(idle).await.expect("nothing to roll back");
}

/// The thread is held by a job. Behind it stand the commit of the first transaction and,
/// without an answer of that, the first statement of the second one.
async fn behind_a_commit(spoil: Option<&'static str>) -> (Result<(), Fault>, Result<(), Fault>, SqliteRows) {
    let driver = Arc::new(open(Target::Memory));
    write(&driver, &add(), &rows(&[("first", "0", None)])).await.expect("added");
    let prepared = driver.prepare(&catalog(), &add()).expect("prepare");
    let worker = {
        let lease = driver.writer().lease().await.expect("a connection");
        lease.worker().clone()
    };
    let mut one = driver.begin(begin(true)).await.expect("begin");
    driver.run(&mut one, &prepared, &rows(&[("one", "1", None)])).await.expect("added");
    if let Some(sql) = spoil {
        worker.call(move |conn| conn.db.execute_batch(sql).expect("spoils")).await.expect("thread");
    }
    let (release, held) = std::sync::mpsc::channel::<()>();
    let block = worker.hand(move |_| held.recv_timeout(Duration::from_secs(5)).is_ok()).await.expect("thread");
    let first = tokio::spawn({
        let driver = Arc::clone(&driver);
        async move { driver.commit(one).await }
    });
    let second = tokio::spawn({
        let driver = Arc::clone(&driver);
        async move { write(&driver, &add(), &rows(&[("two", "2", None)])).await.map(|_| ()) }
    });
    for _ in 0..200 {
        if worker.waiting() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(worker.waiting(), 3, "the second writer stands behind the commit");
    assert!(!first.is_finished(), "nobody is told before the commit has run");
    release.send(()).expect("the job still waits");
    assert!(crate::worker::heard(block).await.expect("thread"));
    let (first, second) = (first.await.expect("joins"), second.await.expect("joins"));
    (first, second, read(&driver, &all_names(), &ALL()).await)
}

#[tokio::test]
async fn the_next_writer_stands_behind_the_commit() {
    let (first, second, found) = behind_a_commit(None).await;
    assert_eq!((first, second), (Ok(()), Ok(())));
    assert_eq!(column(&found, 0), vec![text("first"), text("one"), text("two")]);
}

/// A rule that is looked at by COMMIT only: the first is refused and its rows go, and the
/// one behind it is not harmed.
#[tokio::test]
async fn a_commit_that_fails_does_not_harm_the_next_writer() {
    let late = "CREATE TABLE up (id INTEGER PRIMARY KEY);
        CREATE TABLE down (up INTEGER REFERENCES up DEFERRABLE INITIALLY DEFERRED);
        INSERT INTO down VALUES (1);";
    let (first, second, found) = behind_a_commit(Some(late)).await;
    assert!(first.is_err(), "{first:?}");
    assert_eq!(second, Ok(()));
    assert_eq!(column(&found, 0), vec![text("first"), text("two")]);
}
