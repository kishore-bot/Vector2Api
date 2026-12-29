//! The services of a test: what was put in, and run what is due now. In a test no
//! runner takes jobs on its own, so a test decides when they run.

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::time::Instant;
use v2_db_use::{Row, Time};
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::core::Core;
use crate::ids;
use crate::registry::{Job, Registry};
use crate::run::judge::Rules;
use crate::run::one::one;
use crate::run::port::{Claim, Claimed, End, Port, WorkCall};
use crate::run::schedules::Schedules;
use crate::run::tick::{move_on, slots};
use crate::state;
use crate::store::tables::{BINARY, ID, INPUT, NAME, RUN_AT, STATE, TENANT, USER};
use crate::store::test::LISTED;

/// The most jobs of one `run_jobs`: a job that puts itself in again ends here.
const MOST_RUN: usize = 1000;

/// The port of the runner, which also keeps how each job ended.
#[derive(Clone)]
struct Watched {
    core: Arc<Core>,
    ended: Arc<Mutex<Option<End>>>,
}

impl Port for Watched {
    async fn look(&self, names: Vec<String>, many: i64) -> Result<Vec<(String, String)>, Error> {
        self.core.look(names, many).await
    }

    async fn claim(&self, id: &str, slot: &str, most: i64, token: &str, lease: i64) -> Result<Claim, Error> {
        self.core.claim(id, slot, most, token, lease).await
    }

    async fn renew(&self, id: &str, token: &str, lease: i64) -> Result<bool, Error> {
        self.core.renew(id, token, lease).await
    }

    async fn end(&self, id: &str, token: &str, end: &End, answer: Option<&[u8]>) -> Result<bool, Error> {
        *self.ended.lock().unwrap_or_else(PoisonError::into_inner) = Some(end.clone());
        self.core.end(id, token, end, answer).await
    }

    async fn gate(&self, job: &Claimed) -> Result<Option<End>, Error> {
        self.core.gate(job).await
    }

    async fn work(&self, call: WorkCall) -> Result<(i64, Vec<u8>), Error> {
        self.core.work(call).await
    }

    fn warn(&self, message: &str) {
        self.core.warn(message);
    }

    fn warn_rarely(&self, kind: &'static str, message: &str) {
        self.core.warn_rarely(kind, message);
    }
}

fn only_in_a_test() -> Result<(), Error> {
    match v2_sdk::test::on() {
        true => Ok(()),
        false => Err(Error::refused("E_FORBIDDEN", "only the test client may use this: vector2.testing.Client")),
    }
}

/// How one job ended: `[name, id, outcome, error]`.
fn said(name: &str, id: &str, end: Option<End>) -> Value {
    let (outcome, error) = match end {
        Some(End::Done) => ("done", String::new()),
        Some(End::Dead { class, text }) => ("dead", format!("{class}: {text}")),
        Some(End::Again { error, .. }) => {
            let error = error.map_or_else(|| "it did not run".to_owned(), |(class, text)| format!("{class}: {text}"));
            ("retry", error)
        }
        None => ("lost", "its lease was lost".to_owned()),
    };
    json!([name, id, outcome, error])
}

/// The first job that may run, claimed.
async fn next(core: &Arc<Core>, jobs: &Registry, rules: Rules) -> Result<Option<(Job, Claimed, String)>, Error> {
    let names: Vec<String> = jobs.names().cloned().collect();
    if names.is_empty() {
        return Ok(None);
    }
    for (id, name) in core.look(names, 100).await? {
        let Some(job) = jobs.get(&name) else { continue };
        let token = ids::token()?;
        if let Claim::Job(claimed) = core.claim(&id, &job.name, job.concurrency, &token, rules.lease).await? {
            return Ok(Some((job.clone(), *claimed, token)));
        }
    }
    Ok(None)
}

/// Runs the jobs that are due now, one after the other, also those that they put
/// in. The schedules that are due make their runs first.
async fn run_due(core: Arc<Core>) -> Result<Vec<Value>, Error> {
    let jobs = Arc::clone(core.registry().await?);
    slots(&core, &jobs).await?;
    Schedules::new(&jobs).run(&core, Time::now().0).await?;
    let rules = Rules::of(&core.settings);
    let mut all = Vec::new();
    while all.len() < MOST_RUN {
        move_on(&core).await?;
        let Some((job, claimed, token)) = next(&core, &jobs, rules).await? else { return Ok(all) };
        let port = Watched { core: Arc::clone(&core), ended: Arc::default() };
        let ended = Arc::clone(&port.ended);
        let (name, id) = (claimed.name.clone(), claimed.id.clone());
        one(port, job, claimed, token, rules, Instant::now()).await;
        let end = ended.lock().unwrap_or_else(PoisonError::into_inner).take();
        all.push(said(&name, &id, end));
    }
    Err(Error::refused("E_UNAVAILABLE", "jobs still put new ones in after 1000 runs; run_jobs stops here"))
}

fn listed(row: &Row) -> Result<Value, Error> {
    let text: String = row.get(INPUT)?;
    let input = if row.get::<bool>(BINARY)? { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
    Ok(json!({
        "id": row.get::<String>(ID)?,
        "name": row.get::<String>(NAME)?,
        "tenant": row.get::<String>(TENANT)?,
        "user": row.get::<String>(USER)?,
        "due": row.get::<Time>(RUN_AT)?.0,
        "input": input,
        "state": state::word(row.get::<i64>(STATE)?),
    }))
}

async fn list(core: &Core) -> Result<Vec<Value>, Error> {
    // Read from the newest, so that a full table hides only old ones; told oldest first.
    core.run(LISTED, &[]).await?.rows()?.iter().rev().map(listed).collect()
}

fn answer(rows: Vec<Value>) -> Reply {
    Reply::Value(Val::from(Value::Array(rows).to_string().into_bytes()))
}

/// `jobs.test_list/1`. Private, for `testing`.
pub(crate) fn test_list(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        only_in_a_test()?;
        Ok(answer(list(&core).await?))
    })
}

/// `jobs.test_run/1`. Private, for `testing`.
pub(crate) fn test_run(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        only_in_a_test()?;
        Ok(answer(run_due(core).await?))
    })
}
