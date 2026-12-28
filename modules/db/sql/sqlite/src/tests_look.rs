//! `vector2 db rows` on a SQLite file: the database refuses a write, two tenants,
//! hidden columns, personal data, pages, the flavor and the names.

use std::collections::BTreeSet;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver};
use v2_db::look::rows;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op};

use crate::driver::SqliteDriver;
use crate::settings::{Config, Target};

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

fn catalog() -> Catalog {
    let fields = vec![
        field("id", Kind::Int),
        field("tenant", Kind::Text),
        field("title", Kind::Text),
        field("password_hash", Kind::Text),
        Field { encrypted: true, ..field("card", Kind::Text) },
    ];
    Catalog {
        models: vec![Model {
            name: "Order".into(),
            table: "orders".into(),
            fields,
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: vec![vec![FieldId(2)]],
        }],
    }
}

/// A file with 60 rows of tenant `a` and one of tenant `b`.
fn filled(name: &str) -> SqliteDriver {
    let path = std::env::temp_dir().join(format!("v2-look-{name}-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let db = rusqlite::Connection::open(&path).expect("file");
    db.execute_batch("CREATE TABLE orders (id INTEGER PRIMARY KEY, tenant TEXT, title TEXT, password_hash TEXT, card TEXT)")
        .expect("table");
    for id in 1..=61 {
        let (tenant, title) = if id == 61 { ("b", "other tenant") } else { ("a", "<b>mine</b>") };
        db.execute("INSERT INTO orders VALUES (?1, ?2, ?3, 'H4SH', 'C4RD')", (id, tenant, title)).expect("row");
    }
    drop(db);
    let config = Config { entry: String::new(), target: Target::File(path), readers: 1, wait: Duration::from_secs(1), statement: Duration::from_secs(5) };
    SqliteDriver::new(&config)
}

async fn ask(driver: &SqliteDriver, marked: bool, words: &[&str], flavor: &str) -> Result<String, String> {
    let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let marked = if marked { BTreeSet::from([ModelId(0)]) } else { BTreeSet::new() };
    rows(driver, &catalog(), &marked, &words, flavor, &|_| ()).await
}

#[tokio::test]
async fn the_database_refuses_a_write_in_the_transaction_that_reads() {
    let driver = filled("write");
    let catalog = catalog();
    let delete = driver.prepare(&catalog, &Op::Delete { model: ModelId(0), filter: Filter::All(Vec::new()) }).expect("sql");
    let mut tx = driver.begin(Begin { writes: false, limit: Duration::from_secs(3) }).await.expect("begin");
    let ran = driver.run(&mut tx, &delete, &[] as &[Datum]).await;
    let Err(fault) = ran else { panic!("the write ran") };
    assert!(format!("{fault:?}").contains("readonly"), "{fault:?}");
}

#[tokio::test]
async fn one_tenant_no_hidden_column_and_pages_by_the_key() {
    let driver = filled("pages");
    let first = ask(&driver, false, &["orders", "--json", "--tenant=a"], "dev").await.expect("rows");
    for never in ["H4SH", "C4RD", "other tenant", "password_hash", "card"] {
        assert!(!first.contains(never), "{never}: {first}");
    }
    let first: serde_json::Value = serde_json::from_str(&first).expect("json");
    let page = &first["database"]["rows"];
    assert_eq!(page["rows"].as_array().map(Vec::len), Some(50));
    assert_eq!(page["rows"][0][0], "60");
    assert_eq!(page["next"], "11");
    let second = ask(&driver, false, &["orders", "--json", "--tenant=a", "--after=11"], "dev").await.expect("rows");
    let second: serde_json::Value = serde_json::from_str(&second).expect("json");
    let page = &second["database"]["rows"];
    assert_eq!(page["rows"].as_array().map(Vec::len), Some(10));
    assert_eq!(page["rows"][0][0], "10");
    assert!(page["next"].is_null());
}

#[tokio::test]
async fn tenant_and_personal_data_first_and_only_dev_and_known_names() {
    let driver = filled("rules");
    let none = ask(&driver, false, &["orders", "--json"], "dev").await.expect("answer");
    assert!(none.contains("\"note\":\"tenant\"") && !none.contains("mine"), "{none}");
    let held = ask(&driver, true, &["orders", "--json", "--tenant=a"], "dev").await.expect("answer");
    assert!(held.contains("\"note\":\"personal\"") && !held.contains("mine"), "{held}");
    let shown = ask(&driver, true, &["orders", "--json", "--tenant=a", "--personal"], "dev").await.expect("answer");
    assert!(shown.contains("mine"), "{shown}");
    let tables = ask(&driver, false, &["--json"], "dev").await.expect("tables");
    assert!(tables.contains("\"hidden\":\"encrypted\"") && tables.contains("\"indexes\":[[\"title\"]]"), "{tables}");
    for flavor in ["uat", "release"] {
        assert!(ask(&driver, false, &["--json"], flavor).await.is_err_and(|why| why.contains("only with the flavor dev")));
    }
    for table in ["users", "orders; DROP TABLE orders", "sqlite_master"] {
        let refused = ask(&driver, false, &[table, "--json"], "dev").await;
        assert!(refused.is_err_and(|why| why.contains("not a table")), "{table}");
    }
    assert!(ask(&driver, false, &["orders", "--json", "--order=title"], "dev").await.is_err());
}
