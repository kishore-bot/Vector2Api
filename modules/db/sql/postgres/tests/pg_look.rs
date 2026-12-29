//! `vector2 db rows` against a real PostgreSQL: the database refuses a write in
//! the transaction that reads, and only the rows of the chosen tenant come.
//! Ignored unless `VECTOR_TEST_PG` is set, as in `pg_rules.rs`.

use std::collections::BTreeSet;
use std::time::Duration;

use v2_db::driver::{Begin, Driver};
use v2_db::look::rows;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op};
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

/// `vt_look`: id, tenant, title, password.
fn catalog() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Look".into(),
            table: "vt_look".into(),
            fields: vec![
                field("id", Kind::Int),
                field("tenant", Kind::Text),
                field("title", Kind::Text),
                field("password", Kind::Text),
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

async fn setup() -> Option<PgDriver> {
    let settings = Settings::parse("", &pairs()?).expect("VECTOR_TEST_PG is a valid entry");
    let driver = PgDriver::new(&settings).expect("driver");
    let password = settings.password.as_ref().map_or(String::new(), |p| format!(" password={}", p.expose()));
    let url = format!(
        "host={} port={} dbname={} user={}{password}",
        settings.host, settings.port, settings.database, settings.user
    );
    let (client, connection) =
        tokio_postgres::connect(&url, tokio_postgres::NoTls).await.expect("connect for setup");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
        .batch_execute(
            "DROP TABLE IF EXISTS vt_look; \
             CREATE TABLE vt_look (id bigint PRIMARY KEY, tenant text NOT NULL, title text NOT NULL, \
             password text NOT NULL); \
             INSERT INTO vt_look VALUES (1, 'a', 'mine', 'H4SH'), (2, 'b', 'theirs', 'H4SH')",
        )
        .await
        .expect("create table");
    Some(driver)
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG"]
async fn a_read_only_transaction_and_one_tenant() {
    let Some(driver) = setup().await else { return };
    let catalog = catalog();
    let delete = driver.prepare(&catalog, &Op::Delete { model: ModelId(0), filter: Filter::All(Vec::new()) }).expect("sql");
    let begin = Begin { writes: false, limit: Duration::from_secs(3) };
    let mut tx = driver.begin(begin).await.expect("begin");
    let fault = driver.run(&mut tx, &delete, &[]).await.err().expect("the write ran");
    assert!(format!("{fault:?}").contains("read-only"), "{fault:?}");
    drop(tx);
    let words: Vec<String> = ["vt_look", "--json", "--tenant=a"].map(str::to_owned).to_vec();
    let out = rows(&driver, &catalog, &BTreeSet::new(), &words, "dev", &|_| ()).await.expect("rows");
    assert!(out.contains("mine") && !out.contains("theirs") && !out.contains("H4SH"), "{out}");
}
