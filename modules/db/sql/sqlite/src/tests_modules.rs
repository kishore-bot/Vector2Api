//! `take` and `put` of modules on a real `:memory:` database, and tables that a
//! later load adds. Written and compiled, not run yet.

use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, Unique};
use v2_db::op::{Filter, Op, Put, Slot};
use v2_db::plan::{Math, Order, Sign};

use crate::driver::SqliteDriver;
use crate::rows::SqliteRows;
use crate::settings::{Config, Target};

const JOBS: ModelId = ModelId(0);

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

/// `jobs`: id (counted), tenant, name (unique), code (unique), count.
fn jobs(table: &str) -> Model {
    let mut id = field("id", Kind::Int);
    id.made = Some(Made::Key);
    let unique = |at| Unique { fields: vec![FieldId(at)], across_tenants: false };
    Model {
        name: table.into(),
        table: table.into(),
        fields: vec![id, field("tenant", Kind::Text), field("name", Kind::Text), field("code", Kind::Text), field("count", Kind::Int)],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique: vec![unique(2), unique(3)],
        index: Vec::new(),
    }
}

fn catalog() -> Catalog {
    Catalog { models: vec![jobs("v2_jobs")] }
}

fn open() -> SqliteDriver {
    SqliteDriver::new(&Config {
        entry: String::new(),
        target: Target::Memory,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    })
}

fn same(field: u16, slot: u16) -> Filter {
    Filter::Compare { field: FieldId(field), sign: Sign::Equal, slot: Slot(slot) }
}

/// Adds (tenant, name, code, count). `up` counts the row that is there.
fn put(up: bool) -> Op {
    let count = Put::Math {
        op: Math::Add,
        left: Box::new(Put::Column(FieldId(4))),
        right: Box::new(Put::Slot(Slot(3))),
    };
    Op::Upsert {
        model: JOBS,
        values: (1..5).map(|at| (FieldId(at), Put::Slot(Slot(at - 1)))).collect(),
        conflict: vec![FieldId(1), FieldId(2)],
        find: Filter::All(vec![same(2, 1)]),
        guard: Filter::All(vec![same(1, 0)]),
        set: if up { vec![(FieldId(4), count)] } else { Vec::new() },
        owned: Vec::new(),
        give: vec![FieldId(2), FieldId(4)],
    }
}

fn values(name: &str, code: &str, count: i64) -> Vec<Datum> {
    let text = |value: &str| Datum::Text(value.into());
    vec![text("t"), text(name), text(code), Datum::Int(count)]
}

async fn write(driver: &SqliteDriver, op: &Op, values: &[Datum]) -> Result<SqliteRows, Fault> {
    let prepared = driver.prepare(&catalog(), op).expect("prepare");
    let mut tx = driver.begin(Begin { writes: true, limit: Duration::from_secs(2) }).await?;
    let rows = driver.run(&mut tx, &prepared, values).await?;
    driver.commit(tx).await?;
    Ok(rows)
}

fn row(rows: &SqliteRows, at: usize) -> Vec<Datum> {
    (0..3).map(|column| rows.get(at, column).expect("a cell")).collect()
}

#[tokio::test]
async fn a_put_says_new_once_and_then_counts_the_same_row() {
    let driver = open();
    let name = Datum::Text("a".into());
    let first = write(&driver, &put(true), &values("a", "1", 5)).await.expect("added");
    assert_eq!(row(&first, 0), vec![name.clone(), Datum::Int(5), Datum::Bool(true)]);
    let second = write(&driver, &put(true), &values("a", "1", 5)).await.expect("changed");
    assert_eq!(row(&second, 0), vec![name.clone(), Datum::Int(10), Datum::Bool(false)]);
    let kept = write(&driver, &put(false), &values("a", "1", 7)).await.expect("kept");
    assert_eq!(row(&kept, 0), vec![name, Datum::Int(10), Datum::Bool(false)]);
}

#[tokio::test]
async fn a_conflict_on_another_unique_rule_changes_no_row() {
    let driver = open();
    write(&driver, &put(true), &values("a", "1", 5)).await.expect("added");
    let other = write(&driver, &put(true), &values("b", "1", 5)).await;
    assert!(matches!(other, Err(Fault::Taken { .. })));
    let kept = write(&driver, &put(false), &values("a", "1", 5)).await.expect("kept");
    assert_eq!(kept.get(0, 1).expect("count"), Datum::Int(5));
}

#[tokio::test]
async fn a_take_gives_the_new_values_in_the_order_of_the_old_ones() {
    let driver = open();
    for (name, count) in [("a", 1), ("b", 3), ("c", 2)] {
        write(&driver, &put(true), &values(name, name, count)).await.expect("added");
    }
    let take = Op::Take {
        model: JOBS,
        fields: vec![FieldId(2), FieldId(4)],
        filter: Filter::All(vec![same(1, 0)]),
        order: vec![Order { field: FieldId(4), down: true }],
        limit: Slot(1),
        set: vec![(FieldId(4), Put::Slot(Slot(2)))],
    };
    let taken = write(&driver, &take, &[Datum::Text("t".into()), Datum::Int(2), Datum::Int(0)])
        .await
        .expect("taken");
    assert_eq!(taken.len(), 2);
    for (at, name) in ["b", "c"].into_iter().enumerate() {
        assert_eq!(taken.get(at, 0).expect("name"), Datum::Text(name.into()));
        assert_eq!(taken.get(at, 1).expect("count"), Datum::Int(0));
    }
}

#[tokio::test]
async fn a_table_of_a_later_load_is_made_in_an_open_database() {
    let driver = open();
    write(&driver, &put(true), &values("a", "1", 5)).await.expect("added");
    let more = Catalog { models: vec![jobs("v2_jobs"), jobs("v2_more")] };
    driver.joined(&more).expect("joined");
    let mut op = put(true);
    if let Op::Upsert { model, .. } = &mut op {
        *model = ModelId(1);
    }
    let prepared = driver.prepare(&more, &op).expect("prepare");
    let mut tx = driver.begin(Begin { writes: true, limit: Duration::from_secs(2) }).await.expect("begin");
    driver.run(&mut tx, &prepared, &values("a", "1", 5)).await.expect("added");
    driver.commit(tx).await.expect("commit");
}
