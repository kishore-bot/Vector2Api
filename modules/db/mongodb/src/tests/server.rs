//! Tests that need a replica set. Without `VECTOR_TEST_MONGO` they do nothing:
//! `VECTOR_TEST_MONGO="host=127.0.0.1 port=27017 name=vtest tls=off"`.

use std::path::Path;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::FieldId;
use v2_db::op::{Filter, Op, Put, Slot};

use super::catalog;
use crate::driver::MongoDriver;
use crate::settings::Settings;

fn driver() -> Option<MongoDriver> {
    let text = std::env::var("VECTOR_TEST_MONGO").ok()?;
    let pairs: Vec<(String, String)> = text
        .split_whitespace()
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    let settings = Settings::parse("", &pairs, Path::new("/")).expect("VECTOR_TEST_MONGO is a valid entry");
    Some(MongoDriver::new(settings))
}

#[tokio::test]
async fn a_count_after_a_lock_cannot_give_one_number_twice() {
    let Some(driver) = driver() else { return };
    let catalog = catalog();
    let all = Filter::All(Vec::new());
    let prepare = |op: &Op| driver.prepare(&catalog, op).expect("MongoDB can do it");
    let add = prepare(&Op::Insert {
        model: v2_db::model::ModelId(0),
        values: vec![(FieldId(1), Put::Slot(Slot(0)))],
        owned: Vec::new(),
        give: vec![FieldId(0)],
    });
    let lock = prepare(&Op::Lock { model: v2_db::model::ModelId(0), filter: all.clone() });
    let count = prepare(&Op::Counts {
        model: v2_db::model::ModelId(0),
        filter: all.clone(),
        marks: vec![all.clone()],
    });
    let begin = Begin { writes: true, limit: Duration::from_secs(5) };

    // A row that both lock.
    let mut tx = driver.begin(begin).await.expect("a replica set");
    driver.run(&mut tx, &add, &[Datum::Int(0)]).await.expect("an add");
    driver.commit(tx).await.expect("a commit");

    let mut first = driver.begin(begin).await.expect("begin");
    let mut second = driver.begin(begin).await.expect("begin");
    // The second takes its snapshot before the first commits.
    let before = driver.run(&mut second, &count, &[]).await.expect("a count");
    assert!(matches!(before.get(0, 0), Ok(Datum::Int(_))));
    driver.run(&mut first, &lock, &[]).await.expect("a lock");
    driver.run(&mut first, &add, &[Datum::Int(1)]).await.expect("an add");
    driver.commit(first).await.expect("a commit");
    let answer = driver.run(&mut second, &lock, &[]).await;
    assert!(matches!(answer, Err(Fault::Contended(_))));
}
