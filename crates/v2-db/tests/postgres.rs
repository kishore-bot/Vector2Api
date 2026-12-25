//! Against a real PostgreSQL server, which `tests/postgres.sh` starts.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use v2_core::Value;
use v2_db::{Begin, Error, Isolation, Param, Pool, Savepoint, Settings, Tls};

struct Server {
    port: u16,
    password: String,
    /// Holds its input open. The server ends with this process.
    _child: Child,
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

/// Writes a certificate for 127.0.0.1 that signs itself.
fn certificate(name: &str) -> (PathBuf, PathBuf) {
    let made = rcgen::generate_simple_self_signed(["127.0.0.1".into()]).unwrap();
    let cert = folder().join(format!("{name}.pem"));
    let key = folder().join(format!("{name}.key"));
    std::fs::write(&cert, made.cert.pem()).unwrap();
    std::fs::write(&key, made.signing_key.serialize_pem()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    (cert, key)
}

static SERVER: LazyLock<Server> = LazyLock::new(|| {
    let (cert, key) = certificate("server");
    let mut child = Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/postgres.sh"
        ))
        .args([cert, key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let words: Vec<_> = line.split_whitespace().collect();
    let ["ready", port, password] = words[..] else {
        panic!("these tests need PostgreSQL, see tests/postgres.sh");
    };
    Server {
        port: port.parse().unwrap(),
        password: password.into(),
        _child: child,
    }
});

fn settings(database: &str) -> Settings {
    Settings {
        host: "127.0.0.1".into(),
        port: SERVER.port,
        database: database.into(),
        user: "vector".into(),
        password: Some(SERVER.password.clone()),
        tls: Tls::Auto,
        size: 4,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    }
}

/// A new database, and a pool that looks at it from outside.
async fn database(name: &str) -> (Settings, Pool) {
    let admin = pool(&settings("postgres"));
    let made = admin.query(&format!("CREATE DATABASE {name}"), &[]).await;
    made.unwrap();
    (settings(name), admin)
}

fn pool(settings: &Settings) -> Pool {
    Pool::new(settings).unwrap()
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

async fn ask(pool: &Pool, sql: &str, params: &[Param]) -> Value {
    pool.query(sql, params).await.unwrap().get(0, 0).unwrap()
}

async fn refused(pool: &Pool, sql: &str, value: Value) -> String {
    match pool.query(sql, &[Param::One(value)]).await {
        Err(Error::Param { place: 1, message }) => message,
        other => panic!("{other:?}"),
    }
}

const CONNECTIONS: &str = "SELECT count(*) FROM pg_stat_activity WHERE datname = $1";

/// Waits until the server has `count` connections to the database.
async fn until_connections(admin: &Pool, name: &str, count: i64) {
    let start = Instant::now();
    while ask(admin, CONNECTIONS, &[text(name).into()]).await != Value::Int(count) {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "still not {count}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn values_come_back_as_they_were() {
    let pool = pool(&settings("postgres"));
    let uuid = "0198c0de-0000-7000-8000-00000000abcd";
    for (ty, value) in [
        ("bool", Value::Bool(true)),
        ("bool", Value::Bool(false)),
        ("int2", Value::Int(-32768)),
        ("int4", Value::Int(2_147_483_647)),
        ("int8", Value::Int(i64::MIN)),
        ("float4", Value::Float(1.5)),
        ("float8", Value::Float(0.1)),
        ("text", text("")),
        ("text", text("நன்றி 🚀 \"quoted\" \\ \n")),
        ("varchar", text("x")),
        ("uuid", text(uuid)),
        ("date", text("2024-02-29")),
        ("timestamptz", text("2026-12-21T01:02:03.000042+00:00")),
        ("timestamp", text("1999-12-31T23:59:59")),
        ("numeric", text("-12345678901234567890.0100")),
        ("json", text("{\"a\":  1}")),
        ("jsonb", text("{\"a\": [1, null]}")),
    ] {
        let sql = format!("SELECT $1::{ty}");
        assert_eq!(
            ask(&pool, &sql, &[value.clone().into()]).await,
            value,
            "{ty}"
        );
        assert_eq!(ask(&pool, &sql, &[Value::Null.into()]).await, Value::Null);
    }
    let sum = "SELECT $1::int4 + $2::int8";
    let both = [Value::Int(2).into(), Value::Int(40).into()];
    assert_eq!(ask(&pool, sum, &both).await, Value::Int(42));
    // An integer is exact as a decimal number too.
    let ten = ask(&pool, "SELECT $1::numeric", &[Value::Int(i64::MIN).into()]).await;
    assert_eq!(ten, text("-9223372036854775808"));
}

/// The server writes thousands of values as text itself.
#[tokio::test]
async fn dates_and_decimals_read_like_the_server_writes_them() {
    let pool = pool(&settings("postgres"));
    let stamp = "'YYYY-MM-DD\"T\"HH24:MI:SS.US'";
    for (what, sql) in [
        (
            "date",
            "SELECT d, d::text FROM (SELECT '0001-01-01'::date + n * 1213 AS d
             FROM generate_series(0, 3010) n UNION ALL VALUES ('9999-12-31'::date),
             ('1900-02-28'), ('1900-03-01'), ('2000-02-29'), ('2100-03-01')) x"
                .to_string(),
        ),
        (
            "timestamptz",
            format!(
                "SELECT t, replace(to_char(t AT TIME ZONE 'UTC', {stamp}), '.000000', '') || '+00:00'
                 FROM (SELECT '0001-01-02T00:00:00Z'::timestamptz
                 + n * interval '1213 days 5 hours 7 minutes 11.000013 seconds' AS t
                 FROM generate_series(0, 3000) n) x"
            ),
        ),
        (
            "timestamp",
            format!(
                "SELECT t, replace(to_char(t, {stamp}), '.000000', '') FROM (SELECT
                 '1969-07-20T20:17:40'::timestamp + n * interval '0.25 seconds' AS t
                 FROM generate_series(-500, 500) n) x"
            ),
        ),
        (
            "numeric",
            "SELECT v, v::text FROM (SELECT (n * 7919)::numeric(40, 12) / 10::numeric ^ (abs(n) % 30)
             * CASE WHEN n % 3 = 0 THEN 10::numeric ^ (abs(n) % 40) ELSE 1 END AS v
             FROM generate_series(-2000, 2000) n UNION ALL VALUES (0), (0.0000), (10000),
             (100000000), (0.0001), (0.00001234), (12.50), (1e100), (1e-100)) x"
                .to_string(),
        ),
        (
            "uuid",
            "SELECT u, u::text FROM (SELECT gen_random_uuid() AS u
             FROM generate_series(1, 100)) x"
                .to_string(),
        ),
    ] {
        let rows = pool.query(&sql, &[]).await.unwrap();
        assert!(rows.len() >= 100, "{what}");
        for row in 0..rows.len() {
            assert_eq!(rows.get(row, 0), rows.get(row, 1), "{what}");
        }
    }
}

#[tokio::test]
async fn a_value_that_does_not_fit_is_refused_and_never_changed() {
    let pool = pool(&settings("postgres"));
    for (ty, value) in [
        ("int2", Value::Int(32768)),
        ("int4", Value::Int(2_147_483_648)),
        ("int4", Value::Int(-2_147_483_649)),
        ("float8", Value::Int((1 << 53) + 1)),
        ("float4", Value::Int((1 << 24) + 1)),
        ("float4", Value::Float(1e300)),
    ] {
        let message = refused(&pool, &format!("SELECT $1::{ty}"), value).await;
        assert!(message.contains("too large"), "{message}");
    }
    for (ty, value) in [
        ("int4", text("5")),
        ("bool", text("true")),
        ("float8", text("1")),
        ("int4", Value::Float(1.0)),
        ("int4", Value::Bool(true)),
        ("bool", Value::Int(1)),
        ("text", Value::Int(1)),
        ("uuid", Value::Int(1)),
        ("int4[]", Value::Int(1)),
        ("int4[]", text("{1}")),
    ] {
        let message = refused(&pool, &format!("SELECT $1::{ty}"), value).await;
        assert!(message.contains("does not suit the type"), "{message}");
    }
    match pool
        .query("SELECT $1::text", &[Param::One(text("a\0b"))])
        .await
    {
        Err(Error::Unstorable { place: 1, message }) => {
            assert!(message.contains("zero byte"), "{message}");
        }
        other => panic!("{other:?}"),
    }

    let few = pool
        .query("SELECT $1::int4 + $2::int4", &[Value::Int(1).into()])
        .await;
    assert!(matches!(few, Err(Error::Param { place: 2, .. })), "{few:?}");
    let many = pool.query("SELECT 1", &[Value::Int(1).into()]).await;
    assert!(
        matches!(many, Err(Error::Param { place: 1, .. })),
        "{many:?}"
    );
}

#[tokio::test]
async fn replica_pool_sessions_default_to_read_only_after_reset() {
    let mut settings = settings("postgres");
    settings.size = 1;
    let reader = Pool::read_only(&settings).unwrap();
    let mode = "SHOW transaction_read_only";
    assert_eq!(ask(&reader, mode, &[]).await, text("on"));
    reader.sql("SELECT 1", &[]).await.unwrap();
    assert_eq!(ask(&reader, mode, &[]).await, text("on"));
    let result = reader.query("CREATE TABLE forbidden (id int)", &[]).await;
    assert!(matches!(result, Err(Error::Refused { code, .. }) if code == "25006"));
    assert_eq!(ask(&pool(&settings), mode, &[]).await, text("off"));
}

#[tokio::test]
async fn batch_keys_reuse_one_statement_per_model() {
    let mut settings = settings("postgres");
    settings.size = 1;
    let pool = pool(&settings);
    let sql = "SELECT count(*) FROM generate_series(1::bigint, 1000) AS t(id) WHERE id = ANY($1)";
    for count in [1, 100, 1000] {
        let ids = Param::List((1..=count).map(Value::Int).collect());
        assert_eq!(ask(&pool, sql, &[ids]).await, Value::Int(count));
    }
    let prepared = "SELECT count(*) FROM pg_prepared_statements WHERE statement = $1";
    assert_eq!(
        ask(&pool, prepared, &[text(sql).into()]).await,
        Value::Int(1)
    );
    for invalid in [Value::Bool(true), Value::Float(1.0)] {
        let mixed = Param::List(vec![Value::Int(1), invalid]);
        let result = pool.query(sql, &[mixed]).await;
        assert!(matches!(result, Err(Error::Param { place: 1, .. })));
    }
    for (ty, key) in [
        ("uuid", "0198c0de-0000-7000-8000-00000000abcd"),
        ("text", "a,\"b\\c"),
    ] {
        let sql = format!("SELECT $2::{ty} = ANY($1)");
        let params = [Param::List(vec![text(key)]), text(key).into()];
        assert_eq!(ask(&pool, &sql, &params).await, Value::Bool(true));
    }
}

#[tokio::test]
async fn a_text_is_never_sql() {
    let (settings, _) = database("injection").await;
    let pool = pool(&settings);
    pool.query("CREATE TABLE notes (id serial, body text)", &[])
        .await
        .unwrap();
    let attacks = [
        "'); DROP TABLE notes; --",
        "' OR '1'='1",
        "$1",
        "\\'; SELECT pg_sleep(9); --",
        "\",\"b\"}",
        "NULL",
        "{a,b}",
        "a,b\\",
    ];
    for attack in attacks {
        let made = pool
            .query(
                "INSERT INTO notes (body) VALUES ($1)",
                &[text(attack).into()],
            )
            .await
            .unwrap();
        assert_eq!((made.changed(), made.len()), (1, 0));
        let same = "SELECT body FROM notes WHERE body = $1";
        let found = ask(&pool, same, &[text(attack).into()]).await;
        assert_eq!(found, text(attack));
    }
    // The same inside a list.
    let list = Param::List(attacks.map(text).into());
    let count = "SELECT count(*) FROM notes WHERE body = ANY($1)";
    assert_eq!(
        ask(&pool, count, std::slice::from_ref(&list)).await,
        Value::Int(8)
    );
    for (i, attack) in attacks.iter().enumerate() {
        let item = "SELECT ($1::text[])[$2]";
        let place = Value::Int(i as i64 + 1).into();
        assert_eq!(ask(&pool, item, &[list.clone(), place]).await, text(attack));
    }
    // A second statement in one text is refused.
    let two = pool.query("SELECT 1; DROP TABLE notes", &[]).await;
    assert!(matches!(two, Err(Error::Refused { .. })), "{two:?}");
    assert_eq!(
        ask(&pool, "SELECT count(*) FROM notes", &[]).await,
        Value::Int(8)
    );
}

#[tokio::test]
async fn lists() {
    let pool = pool(&settings("postgres"));
    let numbers = |n: &[i64]| Param::List(n.iter().map(|n| Value::Int(*n)).collect());
    let total = "SELECT sum(n) FROM unnest($1::int4[]) n";
    assert_eq!(
        ask(&pool, total, &[numbers(&[1, 2, -3, 4])]).await,
        Value::Int(4)
    );
    assert_eq!(ask(&pool, total, &[numbers(&[])]).await, Value::Null);
    let nulls = Param::List(vec![Value::Null, Value::Int(1)]);
    let count = "SELECT count(*) FROM unnest($1::int4[]) n WHERE n IS NULL";
    assert_eq!(ask(&pool, count, &[nulls]).await, Value::Int(1));
    let mixed = [
        ("bool[]", Value::Bool(true), "{t}"),
        ("float8[]", Value::Float(-1.5e300), "{-1.5e+300}"),
        ("numeric[]", text("1.50"), "{1.50}"),
        ("date[]", text("2026-12-21"), "{2026-12-21}"),
    ];
    for (ty, value, want) in mixed {
        let sql = format!("SELECT $1::{ty}::text");
        let got = ask(&pool, &sql, &[Param::List(vec![value])]).await;
        assert_eq!(got, text(want));
    }
    for (ty, value) in [
        ("int4[]", Value::Int(1 << 40)),
        ("int4", Value::Int(1)),
        ("int4[]", text("1")),
    ] {
        let got = pool
            .query(&format!("SELECT $1::{ty}"), &[Param::List(vec![value])])
            .await;
        assert!(matches!(got, Err(Error::Param { place: 1, .. })), "{got:?}");
    }
}

#[tokio::test]
async fn what_cannot_be_read_is_an_error() {
    let pool = pool(&settings("postgres"));
    for value in [
        "'infinity'::date",
        "'0044-03-15 BC'::date",
        "'10000-01-01'::date",
        "'-infinity'::timestamptz",
        "'NaN'::numeric",
        "'infinity'::numeric",
        "'NaN'::float8",
        "'\\x00'::bytea",
    ] {
        let rows = pool
            .query(&format!("SELECT {value} AS odd"), &[])
            .await
            .unwrap();
        match rows.get(0, 0) {
            Err(Error::Column { name, .. }) => assert_eq!(name, "odd"),
            other => panic!("{value}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn own_types() {
    let (settings, _) = database("own_types").await;
    let pool = pool(&settings);
    pool.query("CREATE TYPE mood AS ENUM ('ok', 'bad')", &[])
        .await
        .unwrap();
    pool.query("CREATE DOMAIN amount AS int4 CHECK (VALUE > 0)", &[])
        .await
        .unwrap();
    assert_eq!(
        ask(&pool, "SELECT $1::mood", &[text("ok").into()]).await,
        text("ok")
    );
    pool.query("CREATE TABLE t (a amount)", &[]).await.unwrap();
    let add = "INSERT INTO t VALUES ($1) RETURNING a";
    assert_eq!(
        ask(&pool, add, &[Value::Int(3).into()]).await,
        Value::Int(3)
    );
    let bad = pool.query(add, &[Value::Int(0).into()]).await;
    let Err(Error::Refused {
        code, constraint, ..
    }) = bad
    else {
        panic!("{bad:?}")
    };
    assert_eq!(
        (code.as_str(), constraint.as_deref()),
        ("23514", Some("amount_check"))
    );
}

#[tokio::test]
async fn errors_do_not_show_values() {
    let (settings, _) = database("duplicate").await;
    let pool = pool(&settings);
    pool.query(
        "CREATE TABLE people (mail text CONSTRAINT one_mail UNIQUE)",
        &[],
    )
    .await
    .unwrap();
    let add = "INSERT INTO people VALUES ($1)";
    pool.query(add, &[text("private-value").into()])
        .await
        .unwrap();
    let error = pool
        .query(add, &[text("private-value").into()])
        .await
        .unwrap_err();
    let shown = format!("{error} {error:?}");
    assert!(
        shown.contains("one_mail") && shown.contains("23505"),
        "{shown}"
    );
    assert!(!shown.contains("private-value"), "{shown}");
    // An error does not hurt the connection.
    assert_eq!(
        ask(&pool, "SELECT count(*) FROM people", &[]).await,
        Value::Int(1)
    );
}

/// PostgreSQL repeats a value of the wrong form in its message.
#[tokio::test]
async fn errors_do_not_show_values_of_the_wrong_form() {
    let (settings, _) = database("wrong_form").await;
    let pool = pool(&settings);
    pool.query("CREATE TYPE mood AS ENUM ('ok')", &[])
        .await
        .unwrap();
    for ty in [
        "uuid",
        "date",
        "timestamptz",
        "numeric",
        "mood",
        "jsonb",
        "varchar(3)",
    ] {
        let sql = format!("SELECT $1::{ty}::text");
        let answer = pool.query(&sql, &[text("private-value").into()]).await;
        if ty == "varchar(3)" {
            assert_eq!(answer.unwrap().get(0, 0), Ok(text("pri"))); // a cast may cut
            continue;
        }
        let error = answer.unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(shown.contains("does not have the form"), "{shown}");
        assert!(!shown.contains("private"), "{shown}");
    }
}

#[tokio::test]
async fn sql_by_hand_leaves_nothing_behind() {
    let (mut settings, admin) = database("by_hand").await;
    settings.size = 1;
    let pool = pool(&settings);
    ask(&pool, "SELECT 1", &[]).await; // the first connection
    // Other tests hold migration locks concurrently on the same PostgreSQL cluster.
    let locks = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND pid = $1";
    let all = "SELECT set_config('statement_timeout', '0', false),
               set_config('search_path', 'other', false), set_config('role', 'pg_monitor', false),
               pg_advisory_lock(4711), pg_backend_pid()";
    let who = pool.sql(all, &[]).await.unwrap().get(0, 4);
    assert_eq!(who, Ok(ask(&pool, "SELECT pg_backend_pid()", &[]).await));
    for (name, value) in [
        ("statement_timeout", "5s"),
        ("search_path", "\"$user\", public"),
        ("role", "none"),
    ] {
        let now = ask(&pool, "SELECT current_setting($1)", &[text(name).into()]).await;
        assert_eq!(now, text(value));
    }
    let pid = who.unwrap();
    assert_eq!(ask(&admin, locks, &[pid.into()]).await, Value::Int(0));
    // Prepared statements stay.
    let kept = ask(&pool, "SELECT count(*) FROM pg_prepared_statements", &[]).await;
    assert!(matches!(kept, Value::Int(4..)), "{kept:?}");
}

#[tokio::test]
async fn sql_by_hand_is_about_rows_only() {
    let pool = pool(&settings("postgres"));
    for sql in [
        "BEGIN",
        "  begin",
        "-- SELECT\nCOMMIT",
        "/* SELECT */ SET statement_timeout = 0",
        "SET ROLE pg_monitor",
        "LISTEN x",
        "PREPARE x AS SELECT 1",
        "DO $$ BEGIN END $$",
        "CREATE TABLE selected (a int4)",
        "selection",
        "",
        "--",
        "/*",
    ] {
        assert_eq!(
            pool.sql(sql, &[]).await.err(),
            Some(Error::Statement),
            "{sql}"
        );
    }
    for sql in [
        "SELECT 1",
        "select 1",
        "\n -- a comment\n /* and */ SELECT 1",
        "(SELECT 1)",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "VALUES (1)",
        "EXPLAIN SELECT 1",
    ] {
        assert!(pool.sql(sql, &[]).await.is_ok(), "{sql}");
    }
}

#[tokio::test]
async fn a_closed_pool_has_no_connections() {
    let (settings, admin) = database("closed").await;
    let pool = pool(&settings);
    ask(&pool, "SELECT 1", &[]).await;
    let busy = pool.clone();
    let last = tokio::spawn(async move { ask(&busy, "SELECT 5 FROM pg_sleep(0.1)", &[]).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    pool.close(Duration::from_secs(2)).await;
    assert_eq!(last.await.unwrap(), Value::Int(5));
    until_connections(&admin, "closed", 0).await;
    assert_eq!(pool.lease().await.err(), Some(Error::PoolTimeout));
}

#[tokio::test]
async fn pool_stats_follow_live_leases_and_waiter_cancellation() {
    let mut config = settings("postgres");
    config.size = 2;
    config.wait = Duration::from_millis(100);
    let pool = pool(&config);
    assert_eq!(pool.stats().capacity, 2);
    let first = pool.lease().await.unwrap();
    drop(pool.lease().await.unwrap());
    assert_eq!(pool.stats().idle, 1);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    let second = pool.lease().await.unwrap();
    let clone = pool.clone();
    let waiter = tokio::spawn(async move { clone.lease().await });
    tokio::task::yield_now().await;
    let busy = pool.stats();
    assert_eq!((busy.in_use, busy.idle, busy.waiting), (2, 0, 1));
    assert!(busy.oldest_ms >= 3000);
    waiter.abort();
    assert!(waiter.await.is_err());
    assert_eq!(pool.stats().waiting, 0);
    assert_eq!(pool.stats().timeouts, 0);
    assert_eq!(pool.lease().await.err(), Some(Error::PoolTimeout));
    assert_eq!(pool.stats().waiting, 0);
    assert_eq!(pool.stats().timeouts, 1);
    drop(first);
    let newer = pool.stats();
    assert_eq!((newer.in_use, newer.idle), (1, 1));
    assert!((100..200).contains(&newer.oldest_ms));
    drop(second);
    let done = pool.stats();
    assert_eq!((done.in_use, done.idle, done.oldest_ms), (0, 2, 0));
    assert_eq!(done.timeouts, 1);
}

#[tokio::test]
async fn pool_stats_exclude_unsuccessful_connections() {
    let mut config = settings("postgres");
    config.password = None;
    let pool = pool(&config);
    assert!(matches!(pool.lease().await, Err(Error::Connect(_))));
    let stats = pool.stats();
    assert_eq!((stats.in_use, stats.waiting, stats.timeouts), (0, 0, 0));
    assert_eq!((stats.idle, stats.oldest_ms), (0, 0));
}

#[tokio::test]
async fn the_pool_has_a_limit_and_a_waiting_time() {
    let (mut settings, admin) = database("small_pool").await;
    settings.size = 2;
    settings.wait = Duration::from_millis(200);
    let pool = pool(&settings);
    let (one, two) = (pool.lease().await.unwrap(), pool.lease().await.unwrap());
    let start = Instant::now();
    assert_eq!(pool.lease().await.err(), Some(Error::PoolTimeout));
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(200) && waited < Duration::from_secs(1));
    drop(one);
    assert_eq!(ask(&pool, "SELECT 1", &[]).await, Value::Int(1));
    drop(two);

    let tasks: Vec<_> = (0..50)
        .map(|n| {
            let pool = pool.clone();
            tokio::spawn(async move {
                let sql = "SELECT $1::int4 FROM pg_sleep(0.002)";
                ask(&pool, sql, &[Value::Int(n).into()]).await == Value::Int(n)
            })
        })
        .collect();
    for task in tasks {
        assert!(task.await.unwrap());
    }
    assert_eq!(
        ask(&admin, CONNECTIONS, &[text("small_pool").into()]).await,
        Value::Int(2)
    );
}

#[tokio::test]
async fn who_waits_first_is_served_first() {
    let mut settings = settings("postgres");
    settings.size = 1;
    let pool = pool(&settings);
    let lease = pool.lease().await.unwrap();
    let (done, mut order) = tokio::sync::mpsc::unbounded_channel();
    for n in 0..5 {
        let (pool, done) = (pool.clone(), done.clone());
        tokio::spawn(async move {
            let _lease = pool.lease().await.unwrap();
            done.send(n).unwrap();
        });
        tokio::task::yield_now().await; // now this one waits
    }
    drop(lease);
    for n in 0..5 {
        assert_eq!(order.recv().await, Some(n));
    }
}

#[tokio::test]
async fn a_query_that_is_given_up_stops_on_the_server() {
    let (mut settings, admin) = database("given_up").await;
    settings.size = 1;
    let pool = pool(&settings);
    pool.query("CREATE TABLE marks (n int4)", &[])
        .await
        .unwrap();
    let sql = "INSERT INTO marks SELECT 1 FROM pg_sleep(1)";
    let soon = Duration::from_millis(100);
    assert!(
        tokio::time::timeout(soon, pool.query(sql, &[]))
            .await
            .is_err()
    );
    assert_eq!(pool.stats().in_use, 0);
    assert_eq!(pool.stats().timeouts, 0);
    // There is one place only, so this also shows that the old one is free.
    let start = Instant::now();
    assert_eq!(ask(&pool, "SELECT 7", &[]).await, Value::Int(7));
    assert!(
        start.elapsed() < Duration::from_millis(700),
        "waited for the query"
    );
    until_connections(&admin, "given_up", 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        ask(&pool, "SELECT count(*) FROM marks", &[]).await,
        Value::Int(0)
    );
}

/// Clients that always leave early must not keep the pool without connections.
#[tokio::test]
async fn a_connection_that_nobody_waited_for_is_kept() {
    let mut settings = settings("postgres");
    settings.size = 2;
    let pool = pool(&settings);
    for _ in 0..2 {
        let one = pool.lease();
        assert!(futures_util::FutureExt::now_or_never(one).is_none());
    }
    let start = Instant::now();
    while pool.stats().idle < 2 {
        assert!(start.elapsed() < Duration::from_secs(5), "thrown away");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(ask(&pool, "SELECT 1", &[]).await, Value::Int(1));
    assert_eq!(pool.stats().idle, 2);
}

/// Starts this and leaves when it has to wait `after` times.
async fn give_up<T>(after: usize, work: impl Future<Output = T>) {
    let mut work = std::pin::pin!(work);
    for _ in 0..=after {
        if futures_util::FutureExt::now_or_never(work.as_mut()).is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
}

#[tokio::test]
async fn a_short_query_that_is_given_up_leaves_a_good_connection() {
    let (mut settings, _admin) = database("given_up_short").await;
    settings.size = 1;
    let pool = pool(&settings);
    let who = "SELECT pg_backend_pid()";
    let made = pool.query("CREATE TABLE marks (n int4)", &[]).await;
    made.unwrap();
    let mut last = ask(&pool, who, &[]).await;
    let mut lost = 0;
    for n in 0..200 {
        // Left at different moments: while it is prepared, sent or answered.
        let sql = "SELECT $1::int4, 'old answer' FROM pg_sleep(0.001)";
        give_up(n % 9, pool.query(sql, &[Value::Int(n as i64).into()])).await;
        let sql = "SELECT $1::int4 + 1";
        let next = ask(&pool, sql, &[Value::Int(n as i64).into()]).await;
        assert_eq!(
            next,
            Value::Int(n as i64 + 1),
            "the answer of another query"
        );
        // In a transaction nothing may stay, and the next one is outside of it.
        let mut lease = pool.lease().await.unwrap();
        give_up(n % 7, async {
            lease.begin(begin(Isolation::ReadCommitted, 5000)).await?;
            let made = lease.query("INSERT INTO marks VALUES (1)", &[]).await;
            made.map(|_| std::future::pending::<()>())?.await;
            Ok::<_, Error>(())
        })
        .await;
        drop(lease);
        let open = "SELECT count(*) FROM pg_locks WHERE pid = pg_backend_pid() \
                    AND relation = 'marks'::regclass";
        assert_eq!(ask(&pool, open, &[]).await, Value::Int(0));
        let now = ask(&pool, who, &[]).await;
        lost += u32::from(now != last);
        last = now;
    }
    assert_eq!(
        ask(&pool, "SELECT count(*) FROM marks", &[]).await,
        Value::Int(0)
    );
    // On a busy computer a query may need more than the 20 ms that it gets.
    assert!(lost <= 5, "lost in {lost} of 200 rounds");
}

#[tokio::test]
async fn half_prepared_statements_do_not_pile_up() {
    let mut settings = settings("postgres");
    settings.size = 1;
    let pool = pool(&settings);
    ask(&pool, "SELECT 1", &[]).await;
    for n in 0..100 {
        give_up(0, pool.query(&format!("SELECT {n} AS half"), &[])).await;
    }
    let kept = "SELECT count(*) FROM pg_prepared_statements WHERE statement LIKE '%AS half'";
    let Value::Int(kept) = ask(&pool, kept, &[]).await else {
        panic!("not a number");
    };
    assert!(kept <= 17, "{kept} statements that nobody can use");
}

#[tokio::test]
async fn a_slow_statement_is_stopped() {
    let mut settings = settings("postgres");
    settings.size = 1;
    settings.statement = Duration::from_millis(100);
    let pool = pool(&settings);
    let who = "SELECT pg_backend_pid()";
    let before = ask(&pool, who, &[]).await;
    let start = Instant::now();
    let slow = pool.query("SELECT pg_sleep(5)", &[]).await;
    assert_eq!(slow.err(), Some(Error::Timeout));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "the server did not stop it"
    );
    // The server said so itself, so the connection is still good.
    assert_eq!(ask(&pool, who, &[]).await, before);
}

/// Passes bytes on until it is told to hold them back.
async fn relay(frozen: Arc<AtomicBool>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let server = tokio::net::TcpStream::connect(("127.0.0.1", SERVER.port))
                .await
                .unwrap();
            let ((cr, cw), (sr, sw)) = (client.into_split(), server.into_split());
            for (mut from, mut to) in [(cr, sw), (sr, cw)] {
                let frozen = frozen.clone();
                tokio::spawn(async move {
                    let mut buffer = [0; 4096];
                    while let Ok(n @ 1..) = from.read(&mut buffer).await {
                        while frozen.load(Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        if to.write_all(&buffer[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        }
    });
    port
}

#[tokio::test]
async fn a_server_that_is_silent_does_not_hold_a_request_forever() {
    let frozen = Arc::new(AtomicBool::new(false));
    let mut settings = settings("postgres");
    settings.port = relay(frozen.clone()).await;
    settings.statement = Duration::from_millis(100);
    let pool = pool(&settings);
    let mut lease = pool.lease().await.unwrap();
    lease.query("SELECT 1", &[]).await.unwrap();
    frozen.store(true, Ordering::Relaxed);
    let start = Instant::now();
    assert_eq!(
        lease.query("SELECT 2", &[]).await.err(),
        Some(Error::Timeout)
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    frozen.store(false, Ordering::Relaxed);
    // Nobody may use this connection again, not even the same lease.
    assert_eq!(lease.query("SELECT 3", &[]).await.err(), Some(Error::Lost));
    drop(lease);
    assert_eq!(ask(&pool, "SELECT 4", &[]).await, Value::Int(4));
}

/// Else the server could see more connections than the pool may have.
#[tokio::test]
async fn a_place_is_free_only_when_the_old_connection_is_gone() {
    let frozen = Arc::new(AtomicBool::new(false));
    let mut settings = settings("postgres");
    settings.port = relay(frozen.clone()).await;
    settings.size = 1;
    settings.wait = Duration::from_millis(200);
    let pool = pool(&settings);
    ask(&pool, "SELECT 1", &[]).await;
    frozen.store(true, Ordering::Relaxed);
    let soon = Duration::from_millis(50);
    let given_up = tokio::time::timeout(soon, pool.query("SELECT 2", &[])).await;
    assert!(given_up.is_err());
    // The request to cancel cannot arrive.
    assert_eq!(pool.lease().await.err(), Some(Error::PoolTimeout));
    frozen.store(false, Ordering::Relaxed);
    assert_eq!(ask(&pool, "SELECT 3", &[]).await, Value::Int(3));
}

#[tokio::test]
async fn a_lost_connection_is_replaced() {
    let (mut settings, admin) = database("lost").await;
    settings.size = 1;
    let pool = pool(&settings);
    let kill = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1";
    let sleeper = pool.clone();
    let query = tokio::spawn(async move { sleeper.query("SELECT pg_sleep(5)", &[]).await });
    until_connections(&admin, "lost", 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    admin.query(kill, &[text("lost").into()]).await.unwrap();
    assert_eq!(query.await.unwrap().err(), Some(Error::Lost));
    assert_eq!(ask(&pool, "SELECT 1", &[]).await, Value::Int(1));
    // And while nobody used it.
    admin.query(kill, &[text("lost").into()]).await.unwrap();
    until_connections(&admin, "lost", 0).await;
    assert_eq!(ask(&pool, "SELECT 2", &[]).await, Value::Int(2));
}

#[tokio::test]
async fn a_connection_that_nobody_needs_is_closed() {
    let (settings, admin) = database("unused").await;
    let pool = pool(&settings);
    let both = (pool.lease().await.unwrap(), pool.lease().await.unwrap());
    drop(both);
    until_connections(&admin, "unused", 2).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(299)).await;
    tokio::time::resume();
    ask(&pool, "SELECT 1", &[]).await;
    assert_eq!(
        ask(&admin, CONNECTIONS, &[text("unused").into()]).await,
        Value::Int(2)
    );
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    ask(&pool, "SELECT 1", &[]).await;
    until_connections(&admin, "unused", 1).await;
    // And without any use.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(301)).await;
    tokio::time::resume();
    pool.close_unused();
    until_connections(&admin, "unused", 0).await;
}

#[tokio::test]
async fn statements_are_prepared_once_and_not_without_end() {
    let mut settings = settings("postgres");
    settings.size = 1;
    let pool = pool(&settings);
    let count = "SELECT count(*) FROM pg_prepared_statements";
    for _ in 0..3 {
        assert_eq!(ask(&pool, count, &[]).await, Value::Int(1));
    }
    for n in 0..300 {
        ask(&pool, &format!("SELECT {n}"), &[]).await;
        // Used all the time, so it stays.
        ask(&pool, "SELECT 'often'", &[]).await;
    }
    let kept = ask(&pool, count, &[]).await;
    assert!(matches!(kept, Value::Int(250..=256)), "{kept:?}");
    let often = "SELECT count(*) FROM pg_prepared_statements
                 WHERE statement = $1 AND generic_plans + custom_plans >= 300";
    let found = ask(&pool, often, &[text("SELECT 'often'").into()]).await;
    assert_eq!(found, Value::Int(1));
}

#[tokio::test]
async fn a_changed_table_does_not_break_old_statements() {
    let (mut settings, admin) = database("changed").await;
    settings.size = 1;
    let pool = pool(&settings);
    pool.query("CREATE TABLE t (a int4)", &[]).await.unwrap();
    pool.query("INSERT INTO t VALUES (1)", &[]).await.unwrap();
    let all = "SELECT * FROM t";
    assert_eq!(ask(&pool, all, &[]).await, Value::Int(1));
    pool.query("ALTER TABLE t ALTER a TYPE text", &[])
        .await
        .unwrap();
    assert_eq!(ask(&pool, all, &[]).await, text("1"));
    pool.query("DEALLOCATE ALL", &[]).await.unwrap();
    assert_eq!(ask(&pool, all, &[]).await, text("1"));
    until_connections(&admin, "changed", 1).await; // all on one connection
}

#[tokio::test]
async fn no_error_shows_the_password() {
    let mut wrong = settings("postgres");
    wrong.password = Some("hunter2-wrong".into());
    let error = pool(&wrong).query("SELECT 1", &[]).await.unwrap_err();
    let shown = format!("{error} {error:?} {wrong:?}");
    assert!(shown.contains("password authentication failed"), "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");

    wrong.port = 1; // nobody listens there
    let error = pool(&wrong).query("SELECT 1", &[]).await.unwrap_err();
    assert!(matches!(error, Error::Connect(_)), "{error:?}");
    assert!(error.to_string().contains("refused"), "{error}");
    assert!(!error.to_string().contains("hunter2"), "{error}");

    wrong.password = None;
    wrong.port = SERVER.port;
    let error = pool(&wrong).query("SELECT 1", &[]).await.unwrap_err();
    assert!(matches!(error, Error::Connect(_)), "{error:?}");
}

#[tokio::test]
async fn tls() {
    let encrypted = "SELECT version FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
    let mut settings = settings("postgres");
    // On this computer it is off unless asked for.
    assert_eq!(ask(&pool(&settings), encrypted, &[]).await, Value::Null);
    settings.tls = Tls::Ca(folder().join("server.pem"));
    let pool_with_tls = pool(&settings);
    assert_eq!(ask(&pool_with_tls, encrypted, &[]).await, text("TLSv1.3"));
    // A cancel request goes through TLS too.
    settings.size = 1;
    let small = pool(&settings);
    let soon = Duration::from_millis(100);
    assert!(
        tokio::time::timeout(soon, small.query("SELECT pg_sleep(4)", &[]))
            .await
            .is_err()
    );
    let start = Instant::now();
    ask(&small, "SELECT 1", &[]).await;
    assert!(start.elapsed() < Duration::from_secs(1));

    let (other, _) = certificate("other");
    settings.tls = Tls::Ca(other);
    let error = pool(&settings).query("SELECT 1", &[]).await.unwrap_err();
    assert!(error.to_string().contains("certificate"), "{error}");
    settings.tls = Tls::Ca(folder().join("missing.pem"));
    assert!(matches!(Pool::new(&settings), Err(Error::Connect(_))));
}

/// A server, or somebody in between, says "no TLS here". Then nothing more may
/// be sent, above all not the password.
#[tokio::test]
async fn tls_is_never_given_up_in_silence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = settings("postgres");
    settings.port = listener.local_addr().unwrap().port();
    settings.tls = Tls::Ca(folder().join("server.pem"));
    let seen = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut asked = [0; 8];
        socket.read_exact(&mut asked).await.unwrap();
        socket.write_all(b"N").await.unwrap();
        let mut rest = Vec::new();
        let _ = socket.read_to_end(&mut rest).await;
        (asked, rest)
    });
    let error = pool(&settings).query("SELECT 1", &[]).await.unwrap_err();
    assert!(matches!(error, Error::Connect(_)), "{error:?}");
    let (asked, rest) = seen.await.unwrap();
    assert_eq!(asked, [0, 0, 0, 8, 4, 210, 22, 47]); // the request for TLS
    assert!(rest.is_empty());
}

#[test]
fn what_the_caller_of_the_api_sees() {
    for (error, code) in [
        (Error::PoolTimeout, "503 E_POOL_TIMEOUT"),
        (Error::Connect("x".into()), "503 E_DATABASE_DOWN"),
        (Error::Lost, "503 E_DATABASE_DOWN"),
        (Error::Timeout, "504 E_DEADLINE"),
    ] {
        let response = v2_core::Response::from(v2_core::Error::from(&error));
        let body = String::from_utf8(response.body.to_vec()).unwrap();
        let (status, name) = code.split_once(' ').unwrap();
        assert_eq!(response.status.as_str(), status);
        assert!(body.contains(&format!("\"{name}\"")), "{body}");
    }
}

fn begin(isolation: Isolation, limit: u64) -> Begin {
    Begin {
        isolation,
        read_only: false,
        limit: Duration::from_millis(limit),
    }
}

const IN_TRANSACTION: &str = "SELECT count(*) FROM pg_stat_activity WHERE datname = $1 AND state LIKE 'idle in transaction%'";

#[tokio::test]
async fn transactions_commit_roll_back_and_never_come_back_open() {
    let (mut settings, admin) = database("transactions").await;
    settings.size = 1;
    let pool = pool(&settings);
    pool.query("CREATE TABLE t (n int)", &[]).await.unwrap();
    let count = "SELECT count(*) FROM t";
    let mut lease = pool.lease().await.unwrap();
    lease
        .begin(begin(Isolation::Serializable, 10_000))
        .await
        .unwrap();
    let level = lease.query("SELECT current_setting('transaction_isolation')", &[]);
    assert_eq!(level.await.unwrap().get(0, 0), Ok(text("serializable")));
    lease.query("INSERT INTO t VALUES (1)", &[]).await.unwrap();
    // Nobody else sees it before the commit.
    let other = Pool::new(&settings).unwrap();
    assert_eq!(ask(&other, count, &[]).await, Value::Int(0));
    lease.commit().await.unwrap();
    assert_eq!(
        lease.commit().await,
        Err(Error::Statement),
        "nothing is open"
    );
    // Savepoints, and a rollback.
    lease
        .begin(begin(Isolation::ReadCommitted, 10_000))
        .await
        .unwrap();
    lease.query("INSERT INTO t VALUES (2)", &[]).await.unwrap();
    lease.savepoint(1, Savepoint::Make).await.unwrap();
    lease.query("INSERT INTO t VALUES (3)", &[]).await.unwrap();
    lease.savepoint(1, Savepoint::RollBack).await.unwrap();
    lease.savepoint(1, Savepoint::Release).await.unwrap();
    let rows = lease.query(count, &[]).await.unwrap().get(0, 0);
    assert_eq!(rows, Ok(Value::Int(2)));
    lease.rollback().await.unwrap();
    // Dropped inside a transaction, it is rolled back before anybody else
    // gets the connection.
    lease
        .begin(begin(Isolation::ReadCommitted, 10_000))
        .await
        .unwrap();
    lease.query("INSERT INTO t VALUES (4)", &[]).await.unwrap();
    drop(lease);
    assert_eq!(ask(&pool, count, &[]).await, Value::Int(1));
    let name = [text("transactions").into()];
    assert_eq!(ask(&admin, IN_TRANSACTION, &name).await, Value::Int(0));
    // A failed transaction, dropped: the rollback comes before the reset.
    let mut lease = pool.lease().await.unwrap();
    lease
        .begin(begin(Isolation::ReadCommitted, 10_000))
        .await
        .unwrap();
    lease
        .sql("SELECT set_config('search_path', 'other', false)", &[])
        .await
        .unwrap();
    assert!(lease.query("SELECT 1/0", &[]).await.is_err());
    let refused = lease.query("SELECT 1", &[]).await;
    assert!(
        matches!(&refused, Err(Error::Refused { code, .. }) if code == "25P02"),
        "{refused:?}"
    );
    let pid = lease.query("SELECT 1", &[]).await;
    drop((lease, pid));
    let path = ask(&pool, "SELECT current_setting('search_path')", &[]).await;
    assert_eq!(path, text("\"$user\", public"));
    assert_eq!(ask(&pool, count, &[]).await, Value::Int(1));
}

#[tokio::test]
async fn migration_transaction_keeps_the_lock_but_discards_the_preview() {
    let (mut settings, _) = database("migration").await;
    settings.size = 1;
    let writer = pool(&settings);
    let peer = pool(&settings);
    let backend = "SELECT pg_backend_pid()";
    let pid = ask(&writer, backend, &[]).await;
    let lock = "SELECT pg_try_advisory_xact_lock(21)";
    let visible = "SELECT to_regclass('public.items') IS NOT NULL";
    let preview = "SELECT to_regclass('pg_temp.items') IS NOT NULL";
    let mut lease = writer.lease().await.unwrap();
    lease
        .begin(begin(Isolation::ReadCommitted, 10_000))
        .await
        .unwrap();
    let locked = lease.query(lock, &[]).await.unwrap().get(0, 0);
    assert_eq!(locked, Ok(Value::Bool(true)));
    lease.savepoint(1, Savepoint::Make).await.unwrap();
    let temp = "CREATE TEMP TABLE items (id bigint PRIMARY KEY)";
    lease.query(temp, &[]).await.unwrap();
    let found = lease.query(preview, &[]).await.unwrap().get(0, 0);
    assert_eq!(found, Ok(Value::Bool(true)));
    lease.savepoint(1, Savepoint::RollBack).await.unwrap();
    lease.savepoint(1, Savepoint::Release).await.unwrap();
    let found = lease.query(preview, &[]).await.unwrap().get(0, 0);
    assert_eq!(found, Ok(Value::Bool(false)));
    assert_eq!(ask(&peer, lock, &[]).await, Value::Bool(false));

    // Neither the schema nor the history row survives an interrupted apply.
    let create = "CREATE TABLE public.items (id bigint PRIMARY KEY)";
    let history = "CREATE TABLE public.history (version int)";
    let record = "INSERT INTO public.history VALUES (1)";
    for sql in [create, history, record] {
        lease.query(sql, &[]).await.unwrap();
    }
    assert_eq!(ask(&peer, visible, &[]).await, Value::Bool(false));
    drop(lease);
    // Reacquiring the only connection waits for the pool's asynchronous cleanup.
    assert_eq!(ask(&writer, backend, &[]).await, pid);
    assert_eq!(ask(&writer, visible, &[]).await, Value::Bool(false));
    assert_eq!(ask(&peer, lock, &[]).await, Value::Bool(true));

    let mut lease = writer.lease().await.unwrap();
    lease
        .begin(begin(Isolation::ReadCommitted, 10_000))
        .await
        .unwrap();
    for sql in [create, history, record] {
        lease.query(sql, &[]).await.unwrap();
    }
    lease.commit().await.unwrap();
    assert_eq!(ask(&peer, visible, &[]).await, Value::Bool(true));
    let version = "SELECT version FROM public.history";
    assert_eq!(ask(&peer, version, &[]).await, Value::Int(1));
}

#[tokio::test]
async fn a_transaction_has_a_time_limit() {
    let (mut settings, admin) = database("too_long").await;
    settings.size = 1;
    let pool = pool(&settings);
    let mut lease = pool.lease().await.unwrap();
    lease
        .begin(begin(Isolation::ReadCommitted, 600))
        .await
        .unwrap();
    lease.query("SELECT pg_sleep(0.4)", &[]).await.unwrap();
    let late = lease.query("SELECT pg_sleep(0.4)", &[]).await;
    assert!(
        matches!(late, Err(Error::Timeout | Error::Lost)),
        "{late:?}"
    );
    drop(lease);
    // Waiting between statements counts too.
    let mut lease = pool.lease().await.unwrap();
    lease
        .begin(begin(Isolation::ReadCommitted, 300))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(lease.query("SELECT 1", &[]).await.is_err());
    drop(lease);
    until_connections(&admin, "too_long", 0).await;
    assert_eq!(ask(&pool, "SELECT 1", &[]).await, Value::Int(1));
}

#[tokio::test]
async fn a_transaction_starts_with_its_first_statement() {
    let (mut settings, admin) = database("first_statement").await;
    settings.size = 1;
    let pool = pool(&settings);
    pool.query("CREATE TABLE t (n int)", &[]).await.unwrap();
    let how = begin(Isolation::RepeatableRead, 10_000);
    let state = "SELECT 1, current_setting('transaction_isolation'), \
                 current_setting('transaction_timeout'), pg_current_xact_id()::text";
    // Unknown the first time, prepared the second time: the order stays.
    for n in 1..=2 {
        let mut lease = pool.lease().await.unwrap();
        let (begun, rows) = lease.begin_and_read(how, state, &[]).await;
        begun.unwrap();
        let rows = rows.unwrap();
        assert_eq!(rows.get(0, 1), Ok(text("repeatable read")));
        assert_eq!(rows.get(0, 2), Ok(text("10s")));
        let again = lease.query(state, &[]).await.unwrap();
        assert_eq!(rows.get(0, 3), again.get(0, 3), "one transaction");
        lease.query("INSERT INTO t VALUES (1)", &[]).await.unwrap();
        let twice = lease.begin_and_read(how, state, &[]).await;
        assert_eq!(twice.0, Err(Error::Statement), "it has started already");
        lease.commit().await.unwrap();
        drop(lease);
        assert_eq!(
            ask(&pool, "SELECT count(*) FROM t", &[]).await,
            Value::Int(n)
        );
    }
    // Only a SELECT, because it runs alone when the start fails.
    let mut lease = pool.lease().await.unwrap();
    let refused = lease
        .begin_and_read(how, "INSERT INTO t VALUES (9)", &[])
        .await;
    assert_eq!(refused.0, Err(Error::Statement));
    // A statement that fails leaves an open transaction, which is rolled back.
    let (begun, rows) = lease.begin_and_read(how, "SELECT n / 0 FROM t", &[]).await;
    assert!(begun.is_ok() && matches!(rows, Err(Error::Refused { .. })));
    lease.rollback().await.unwrap();
    drop(lease);
    assert_eq!(
        ask(&pool, "SELECT count(*) FROM t", &[]).await,
        Value::Int(2)
    );
    let idle = ask(&admin, IN_TRANSACTION, &[text("first_statement").into()]).await;
    assert_eq!(idle, Value::Int(0));
}
