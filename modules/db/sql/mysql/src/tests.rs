//! Tests over the parts together. The first ones need no server. The others read
//! `V2_TEST_MYSQL` = `user:password@host:port/database` (a database that may be
//! emptied of the two test tables) and do nothing without it.

use std::path::Path;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference, Unique};
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::Sign;
use v2_sql::{MySql, Role};

use crate::driver::MyDriver;
use crate::pool::Pool;
use crate::prepare::prepare;
use crate::settings::Settings;

const OWNER: ModelId = ModelId(0);
const TASK: ModelId = ModelId(1);

fn field(name: &str, kind: Kind, made: Option<Made>) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable: false,
        made,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

fn model(name: &str, table: &str, fields: Vec<Field>, unique: Vec<Unique>) -> Model {
    Model {
        name: name.into(),
        table: table.into(),
        fields,
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique,
        index: Vec::new(),
    }
}

/// Owners: id, tenant, name. Tasks: id, tenant, k (unique in a tenant), owner.
fn catalog() -> Catalog {
    let id = || field("id", Kind::Int, Some(Made::Key));
    let tenant = || field("tenant", Kind::Text, None);
    let mut owner = field("owner", Kind::Int, None);
    owner.refers = Some(Reference { model: OWNER, on_delete: OnDelete::Restrict });
    let unique = vec![Unique { fields: vec![FieldId(2)], across_tenants: false }];
    Catalog {
        models: vec![
            model("Owner", "v2test_owners", vec![id(), tenant(), field("name", Kind::Text, None)], Vec::new()),
            model("Task", "v2test_tasks", vec![id(), tenant(), field("k", Kind::Text, None), owner], unique),
        ],
    }
}

fn equals(field: u16, slot: u16) -> Filter {
    Filter::Compare { field: FieldId(field), sign: Sign::Equal, slot: Slot(slot) }
}

fn put(field: u16, slot: u16) -> (FieldId, Put) {
    (FieldId(field), Put::Slot(Slot(slot)))
}

/// Slots: the new owner, the tenant.
fn move_task() -> Op {
    Op::Update {
        model: TASK,
        filter: equals(1, 1),
        set: vec![put(3, 0)],
        owned: vec![Owned { model: OWNER, field: FieldId(3), filter: equals(1, 1) }],
        give: vec![FieldId(0), FieldId(3)],
    }
}

/// Slots: tenant, k, owner.
fn add_task() -> Op {
    Op::Insert {
        model: TASK,
        values: vec![put(1, 0), put(2, 1), put(3, 2)],
        owned: vec![Owned { model: OWNER, field: FieldId(3), filter: equals(1, 0) }],
        give: vec![FieldId(0)],
    }
}

/// Slots: a list of tenants, a list of names.
fn add_owners() -> Op {
    Op::InsertMany {
        model: OWNER,
        values: vec![(FieldId(1), Slot(0)), (FieldId(2), Slot(1))],
        owned: Vec::new(),
        give: vec![FieldId(0), FieldId(2)],
    }
}

#[test]
fn only_the_keys_that_a_step_uses_are_read() {
    let ready = prepare(&catalog(), &move_task()).unwrap();
    let keys: Vec<usize> = ready
        .steps
        .iter()
        .filter(|step| step.role == Role::Keys)
        .map(|step| step.kinds.len())
        .collect();
    // The lock of the owner gives no keys to anyone; the lock of the rows does.
    assert_eq!(keys, vec![0, 1]);
    assert!(ready.keys_used);
}

#[test]
fn a_delete_reads_its_keys_first() {
    let op = Op::Delete { model: TASK, filter: equals(1, 0) };
    let ready = prepare(&catalog(), &op).unwrap();
    assert_eq!(ready.steps[0].role, Role::Keys);
    assert_eq!(ready.steps[0].kinds.to_vec(), vec![Kind::Int]);
}

fn settings() -> Option<Settings> {
    let address = std::env::var("V2_TEST_MYSQL").ok()?;
    let (who, at) = address.rsplit_once('@')?;
    let (user, password) = who.split_once(':')?;
    let (server, database) = at.split_once('/')?;
    let (host, port) = server.rsplit_once(':')?;
    let tls = if host == "localhost" || host == "127.0.0.1" { "off" } else { "auto" };
    let pairs: Vec<(String, String)> = [
        ("user", user),
        ("password", password),
        ("host", host),
        ("port", port),
        ("name", database),
        ("tls", tls),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    Some(Settings::parse("", &pairs, Path::new("/"), "dev").expect("V2_TEST_MYSQL is wrong"))
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

fn list(values: &[&str]) -> Datum {
    Datum::List(values.iter().map(|v| text(v)).collect())
}

const WRITES: Begin = Begin { writes: true, limit: Duration::from_secs(10) };

#[tokio::test]
async fn writes_keep_to_their_tenant_and_their_rules() {
    let Some(settings) = settings() else { return };
    let catalog = catalog();
    let mut conn = Pool::new(&settings).unwrap().lease().await.unwrap();
    for table in ["v2test_tasks", "v2test_owners"] {
        conn.batch(&format!("DROP TABLE IF EXISTS \"{table}\"")).await.unwrap();
    }
    for made in v2_sql::create(&catalog, &MySql).unwrap() {
        conn.batch(&made.sql).await.unwrap();
    }

    let driver = MyDriver {
        pool: Pool::new(&settings).unwrap(),
        transaction: Duration::from_secs(30),
        statement: settings.statement,
    };
    let owners = driver.prepare(&catalog, &add_owners()).unwrap();
    let add = driver.prepare(&catalog, &add_task()).unwrap();
    let change = driver.prepare(&catalog, &move_task()).unwrap();

    let mut tx = driver.begin(WRITES).await.unwrap();
    let values = [list(&["a", "a", "b"]), list(&["one", "two", "other"])];
    let rows = driver.run(&mut tx, &owners, &values).await.unwrap();
    assert_eq!(rows.len(), 3);
    // The answer is in the order of the lists.
    assert_eq!(rows.get(0, 1).unwrap(), text("one"));
    assert_eq!(rows.get(2, 1).unwrap(), text("other"));
    let (first, second, other) = (rows.get(0, 0).unwrap(), rows.get(1, 0).unwrap(), rows.get(2, 0).unwrap());
    driver.run(&mut tx, &add, &[text("a"), text("x"), first.clone()]).await.unwrap();
    driver.run(&mut tx, &add, &[text("b"), text("x"), other.clone()]).await.unwrap();
    // Only the task of tenant a changes, whatever the ids of the owners are.
    let changed = driver.run(&mut tx, &change, &[second.clone(), text("a")]).await.unwrap();
    assert_eq!(changed.count(), 1);
    assert_eq!(changed.get(0, 1).unwrap(), second);
    driver.commit(tx).await.unwrap();

    // An owner of another tenant is missing.
    let mut tx = driver.begin(WRITES).await.unwrap();
    let fault = driver.run(&mut tx, &change, &[other, text("a")]).await.err().unwrap();
    assert_eq!(fault, Fault::Missing { field: "owner".into() });
    // After a failed statement nothing is committed.
    assert!(driver.commit(tx).await.is_err());

    let mut tx = driver.begin(WRITES).await.unwrap();
    let fault = driver.run(&mut tx, &add, &[text("a"), text("x"), first.clone()]).await.err().unwrap();
    assert_eq!(fault, Fault::Taken { rule: "v2test_tasks_tenant_k_key".into() });
    driver.rollback(tx).await.unwrap();

    // A dropped transaction is rolled back, so the same key is free afterwards.
    let mut tx = driver.begin(WRITES).await.unwrap();
    driver.run(&mut tx, &add, &[text("a"), text("y"), first.clone()]).await.unwrap();
    drop(tx);
    let mut tx = driver.begin(WRITES).await.unwrap();
    driver.run(&mut tx, &add, &[text("a"), text("y"), first]).await.unwrap();
    driver.commit(tx).await.unwrap();

    conn.set_limit(Duration::from_millis(100));
    assert_eq!(conn.exec("SELECT SLEEP(2)", Vec::new()).await.err(), Some(Fault::TooSlow));
    assert!(!conn.usable());
}
