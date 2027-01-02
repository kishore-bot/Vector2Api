//! Tests of the connection layer, the SQL functions and the fault names. They use
//! `:memory:` and a file in a new folder of the system temp directory. The tests
//! are compiled and not run (the owner's rule): they are here to be run later.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::types::Value;
use v2_db::driver::Fault;

use crate::lane::Lane;
use crate::settings::{Config, Target};

fn memory() -> Arc<Lane> {
    Arc::new(Lane::new(Target::Memory, false, 1, Duration::from_secs(2)))
}

fn scratch_file(name: &str) -> std::path::PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let folder = std::env::temp_dir().join(format!("v2-sqlite-test-{stamp}"));
    std::fs::create_dir_all(&folder).expect("a temp folder");
    folder.join(name)
}

/// One statement on the connection of a lease, as text.
async fn scalar(lane: &Arc<Lane>, sql: &'static str) -> String {
    let lease = lane.lease().await.expect("a connection");
    lease
        .worker()
        .call(move |conn| {
            conn.db
                .query_row(sql, [], |row| row.get::<_, Value>(0))
                .map(|value| match value {
                    Value::Integer(n) => n.to_string(),
                    Value::Real(x) => x.to_string(),
                    Value::Text(t) => t,
                    Value::Null => "NULL".into(),
                    Value::Blob(_) => "blob".into(),
                })
                .unwrap_or_else(|error| format!("error: {error}"))
        })
        .await
        .expect("the thread answers")
}

#[tokio::test]
async fn sort_keys_and_sums_are_exact_in_sql() {
    let lane = memory();
    assert_eq!(scalar(&lane, "SELECT vector2_sort('10') > vector2_sort('9.5')").await, "1");
    assert_eq!(
        scalar(&lane, "SELECT vector2_sum(x) FROM (SELECT '0.1' AS x UNION ALL SELECT '0.2' UNION ALL SELECT '-0.3')").await,
        "0"
    );
    assert_eq!(
        scalar(&lane, "SELECT vector2_max(x) FROM (SELECT '9' AS x UNION ALL SELECT '10.5')").await,
        "10.5"
    );
    assert_eq!(scalar(&lane, "SELECT vector2_search('Hello, big World', 'world big')").await, "1");
    assert_eq!(scalar(&lane, "SELECT vector2_rank('a b a', 'a')").await, "2");
}

#[tokio::test]
async fn a_file_opens_in_wal_and_a_reader_reads_it() {
    let path = scratch_file("app.db");
    let lane = Arc::new(Lane::new(Target::File(path.clone()), false, 1, Duration::from_secs(2)));
    let lease = lane.lease().await.expect("a file connection");
    let mode: String = lease
        .worker()
        .call(|conn| conn.db.query_row("PRAGMA journal_mode", [], |row| row.get(0)).expect("mode"))
        .await
        .expect("thread");
    assert_eq!(mode.to_lowercase(), "wal");
    drop(lease);
    let _ = std::fs::remove_file(&path);
}

/// The last connection removes the `-wal` by its name when it closes. Late, that would be
/// the one of a new database with the same name, such as the one of the next test, whose
/// readers then fail with "disk I/O error".
#[tokio::test]
async fn nothing_of_a_closed_database_is_still_open() {
    let path = scratch_file("closed.db");
    for round in 0..40 {
        let lane = |reader| Arc::new(Lane::new(Target::File(path.clone()), reader, 2, Duration::from_secs(2)));
        let (writer, readers) = (lane(false), lane(true));
        let made = scalar(&writer, "CREATE TABLE IF NOT EXISTS t (a) RETURNING 1").await;
        assert!(made.starts_with("error"), "no row comes back: {made}");
        scalar(&writer, "INSERT INTO t VALUES (1) RETURNING a").await;
        let (one, two) = (readers.lease().await.expect("one"), readers.lease().await.expect("two"));
        drop((one, two));
        assert!(path.with_extension("db-wal").exists());
        drop((readers, writer));
        assert!(!path.with_extension("db-wal").exists(), "round {round}: a connection is still open");
    }
}

#[tokio::test]
async fn a_statement_over_its_limit_is_too_slow() {
    let lane = memory();
    let lease = lane.lease().await.expect("a connection");
    let answer = lease
        .worker()
        .call(|conn| {
            conn.arm(Duration::from_millis(1));
            let result = conn.db.query_row(
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT max(x) FROM c",
                [],
                |row| row.get::<_, i64>(0),
            );
            conn.disarm();
            result.map_err(|error| crate::fault::plain(&error))
        })
        .await
        .expect("thread");
    assert_eq!(answer, Err(Fault::TooSlow));
}

#[test]
fn a_unique_violation_is_taken_and_a_missing_table_is_broken() {
    let db = rusqlite::Connection::open_in_memory().expect("memory");
    db.execute_batch("CREATE TABLE u (a TEXT UNIQUE); INSERT INTO u VALUES ('x');").expect("setup");
    let taken = db.execute("INSERT INTO u VALUES ('x')", []).unwrap_err();
    assert!(matches!(crate::fault::plain(&taken), Fault::Taken { .. }));
    let missing = db.execute("INSERT INTO nowhere VALUES (1)", []).unwrap_err();
    assert!(matches!(crate::fault::plain(&missing), Fault::Broken(_)));
}

#[test]
fn a_memory_entry_takes_no_readers_setting() {
    let pairs = vec![("kind".to_owned(), "sqlite".to_owned()), ("name".to_owned(), ":memory:".to_owned())];
    let config = Config::parse("", &pairs, std::path::Path::new("/app")).expect("valid");
    assert_eq!(config.target, Target::Memory);
}

#[tokio::test]
async fn a_connection_that_a_cancelled_read_left_busy_is_not_the_next_one() {
    let file = Target::File(scratch_file("busy.db"));
    let lane = Arc::new(Lane::new(file, false, 2, Duration::from_secs(2)));
    let first = lane.lease().await.expect("one");
    let second = lane.lease().await.expect("two");
    let (release, held) = std::sync::mpsc::channel::<()>();
    let call = second.worker().call(move |_| held.recv_timeout(Duration::from_secs(5)).is_ok());
    // The caller leaves while the statement runs.
    assert!(tokio::time::timeout(Duration::from_millis(20), call).await.is_err());
    drop(first);
    drop(second);
    for _ in 0..3 {
        let lease = lane.lease().await.expect("a free one");
        let answer = tokio::time::timeout(Duration::from_millis(500), lease.worker().call(|_| 1)).await;
        assert!(answer.is_ok(), "it waits behind the statement that was left");
    }
    release.send(()).expect("the statement still waits");
}
