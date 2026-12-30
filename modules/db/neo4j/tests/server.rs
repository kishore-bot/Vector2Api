//! Runs against a real server. Set `VECTOR_TEST_NEO4J` to
//! `bolt://user:password@host:port/name`; without it each test passes at once.
//! Only labels that start with `vt2_` are written, and they are removed again.

mod common;

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use common::*;
use neo4rs::{ConfigBuilder, Graph, Query};
use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::model::OnDelete;
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::Sign;
use v2_neo4j::{NeoDriver, wanted};

/// The tests clear the same labels, so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Server {
    driver: NeoDriver,
    graph: Graph,
}

/// None without a server. The schema is made and old test rows are removed.
async fn server() -> Option<Server> {
    let url = std::env::var("VECTOR_TEST_NEO4J").ok()?;
    let rest = url.strip_prefix("bolt://").expect("bolt://user:password@host:port/name");
    let (login, place) = rest.rsplit_once('@').expect("user:password@");
    let (user, password) = login.split_once(':').expect("user:password");
    let (address, database) = place.split_once('/').expect("/name");
    let (host, port) = address.rsplit_once(':').expect("host:port");
    let pairs = [
        ("host", host),
        ("port", port),
        ("name", database),
        ("user", user),
        ("password", password),
        ("tls", "off"),
    ]
    .map(|(key, value)| (key.to_owned(), value.to_owned()));
    let driver = NeoDriver::open("", &pairs, Path::new(".")).expect("settings");
    let config = ConfigBuilder::default()
        .uri(format!("bolt://{address}"))
        .user(user)
        .password(password)
        .db(database)
        .build()
        .expect("config");
    let graph = Graph::connect(config).expect("client");
    for label in ["vt2_tasks", "vt2_projects"] {
        let clear = format!("MATCH (n:`{label}`) DETACH DELETE n");
        graph.run(Query::new(clear)).await.expect("clears");
    }
    for rule in wanted(&catalog()).expect("rules") {
        graph.run(Query::new(rule.statement())).await.expect("makes the rule");
    }
    graph.run(Query::new("CALL db.awaitIndexes()".to_owned())).await.expect("indexes");
    Some(Server { driver, graph })
}

fn block_on<T>(work: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    runtime.expect("a runtime").block_on(work)
}

const WRITE: Begin = Begin { writes: true, limit: Duration::from_secs(5) };
const READ: Begin = Begin { writes: false, limit: Duration::from_secs(5) };

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

fn add_project() -> Op {
    Op::Insert {
        model: PROJECTS,
        values: vec![(TENANT, Put::Slot(Slot(0))), (NAME, Put::Slot(Slot(1)))],
        owned: Vec::new(),
        give: vec![ID],
    }
}

/// An add of a task whose project must belong to the tenant of the request.
fn add_task() -> Op {
    let own = Filter::All(vec![
        Filter::Compare { field: ID, sign: Sign::Equal, slot: Slot(1) },
        of_tenant(),
    ]);
    Op::Insert {
        model: TASKS,
        values: vec![
            (TENANT, Put::Slot(Slot(0))),
            (PROJECT, Put::Slot(Slot(1))),
            (TITLE, Put::Slot(Slot(2))),
        ],
        owned: vec![Owned { model: PROJECTS, field: PROJECT, filter: own }],
        give: vec![ID],
    }
}

/// Runs one write in its own transaction and gives the first value of its row.
async fn write(server: &Server, op: &Op, values: &[Datum]) -> Result<Option<Datum>, Fault> {
    let prepared = server.driver.prepare(&catalog(), op).expect("prepares");
    let mut tx = server.driver.begin(WRITE).await?;
    match server.driver.run(&mut tx, &prepared, values).await {
        Ok(rows) => {
            let first = if rows.is_empty() { None } else { Some(rows.get(0, 0)?) };
            server.driver.commit(tx).await?;
            Ok(first)
        }
        Err(fault) => {
            // The first fault is the answer, also when the rollback fails after it.
            let _ = server.driver.rollback(tx).await;
            Err(fault)
        }
    }
}

#[test]
fn unique_owner_and_cascade_work_as_on_postgres() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    block_on(async {
        let Some(server) = server().await else { return };
        let id = write(&server, &add_project(), &[Datum::Int(1), text("Alpha")]).await;
        let id = id.expect("adds").expect("gives its key");

        let again = write(&server, &add_project(), &[Datum::Int(1), text("Alpha")]).await;
        assert_eq!(again, Err(Fault::Taken { rule: "vt2_projects_tenant_id_name_key".into() }));

        let foreign = write(&server, &add_task(), &[Datum::Int(2), id.clone(), text("x")]).await;
        assert_eq!(foreign, Err(Fault::Missing { field: "project_id".into() }));
        write(&server, &add_task(), &[Datum::Int(1), id, text("x")]).await.expect("adds");

        let delete = Op::Delete { model: PROJECTS, filter: of_tenant() };
        write(&server, &delete, &[Datum::Int(1)]).await.expect("deletes");
        let count = Query::new("MATCH (n:`vt2_tasks`) RETURN count(n) AS c0".to_owned());
        let mut stream = server.graph.execute(count).await.expect("counts");
        let row = stream.next().await.expect("answers").expect("one row");
        assert_eq!(row.get::<i64>("c0").ok(), Some(0), "the tasks go with their project");
    });
}

/// The relationship was made while the model said `cascade`. Now it says something else.
#[test]
fn a_delete_follows_the_model_of_now() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    block_on(async {
        for rule in [OnDelete::Restrict, OnDelete::SetNull] {
            let Some(server) = server().await else { return };
            let id = write(&server, &add_project(), &[Datum::Int(1), text("Alpha")]).await;
            let id = id.expect("adds").expect("gives its key");
            write(&server, &add_task(), &[Datum::Int(1), id, text("x")]).await.expect("adds");
            let mut changed = catalog();
            let links = changed.models.iter_mut().flat_map(|model| model.fields.iter_mut());
            links.filter_map(|field| field.refers.as_mut()).for_each(|link| link.on_delete = rule);

            let delete = Op::Delete { model: PROJECTS, filter: of_tenant() };
            let prepared = server.driver.prepare(&changed, &delete).expect("prepares");
            let mut tx = server.driver.begin(WRITE).await.expect("begins");
            let done = server.driver.run(&mut tx, &prepared, &[Datum::Int(1)]).await.map(drop);
            match &done {
                Ok(()) => server.driver.commit(tx).await.expect("commits"),
                Err(_) => server.driver.rollback(tx).await.expect("rolls back"),
            }
            assert_eq!(done, if rule == OnDelete::Restrict { Err(Fault::InUse { rule: "vt2_tasks".into() }) } else { Ok(()) });
            let count = Query::new("MATCH (n:`vt2_tasks`) RETURN count(n) AS c0".to_owned());
            let mut stream = server.graph.execute(count).await.expect("counts");
            let row = stream.next().await.expect("answers").expect("one row");
            assert_eq!(row.get::<i64>("c0").ok(), Some(1), "{rule:?}: the task stays");
        }
    });
}

#[test]
fn a_write_is_refused_in_a_read_transaction() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    block_on(async {
        let Some(server) = server().await else { return };
        let prepared = server.driver.prepare(&catalog(), &add_project()).expect("prepares");
        let mut tx = server.driver.begin(READ).await.expect("begins");
        let refused = server.driver.run(&mut tx, &prepared, &[Datum::Int(1), text("Beta")]).await;
        assert!(matches!(refused, Err(Fault::Broken(_))));
        server.driver.rollback(tx).await.expect("rolls back");
    });
}
