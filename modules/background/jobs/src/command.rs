//! `jobs.command/1`: `vector2 jobs ...`. `[entry, folder, words, flavor]` ->
//! `[exit, text]`. No list shows the input of a job.

use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use v2_db_use::Time;
use v2_sdk::{AsyncHost, Call, Error, Reply, Val, Work};

use crate::batch;
use crate::core::Core;
use crate::external::texts;
use crate::follow::{self, Ended};
use crate::ids;
use crate::run;
use crate::saga;
use crate::state::{DEAD, READY, RUNNING, WAITING, word};
use crate::store::admin::{DROP, LIST, RETRY, RETRY_ALL};
use crate::store::tables::{ATTEMPT, ERROR, ID, LEFT, MESSAGE, NAME, RUN_AT, STATE};

/// The places of `jobs run` without `--workers` when `[jobs] workers` is 0.
const OWN_PLACES: usize = 8;
const SHOWN: i64 = 100;
const BLOCK: i64 = 500;
const USAGE: &str = "vector2 jobs run [--workers N] | list [--json] | dead [--json] | retry ID | retry-all NAME | drop ID | sagas | sagas retry ID\n\
    Outside dev, retry, retry-all, drop and sagas retry need --confirm with the same ID or NAME.\n";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Order {
    Run(Option<usize>),
    /// `true`: as JSON.
    List(bool),
    Dead(bool),
    Retry(String),
    RetryAll(String),
    Drop(String),
    Sagas,
    SagaRetry(String),
}

/// The order of the words. The `Err` is the text for the user.
pub(crate) fn parse(words: &[String], flavor: &str) -> Result<Order, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (words, confirm) = match words.as_slice() {
        [rest @ .., "--confirm", value] => (rest, Some(*value)),
        all => (all, None),
    };
    let confirmed = |value: &str, order: Order| match confirm {
        _ if flavor == "dev" => Ok(order),
        Some(said) if said == value => Ok(order),
        _ => Err(format!("in {flavor}, add --confirm {value}\n")),
    };
    match words {
        ["run"] => Ok(Order::Run(None)),
        ["run", "--workers", count] => match count.parse() {
            Ok(count @ 1..=256) => Ok(Order::Run(Some(count))),
            _ => Err("--workers takes a number from 1 to 256\n".into()),
        },
        ["list"] => Ok(Order::List(false)),
        ["list", "--json"] => Ok(Order::List(true)),
        ["dead"] => Ok(Order::Dead(false)),
        ["dead", "--json"] => Ok(Order::Dead(true)),
        ["sagas"] => Ok(Order::Sagas),
        ["sagas", "retry", id] => confirmed(id, Order::SagaRetry((*id).to_owned())),
        ["retry", id] => confirmed(id, Order::Retry((*id).to_owned())),
        ["retry-all", name] => confirmed(name, Order::RetryAll((*name).to_owned())),
        ["drop", id] => confirmed(id, Order::Drop((*id).to_owned())),
        _ => Err(USAGE.into()),
    }
}

/// One job of `--json`. Never its input, and of its error only the class: the
/// text of an error may hold personal data.
#[derive(serde::Serialize)]
struct Listed {
    id: String,
    name: String,
    state: &'static str,
    tries: i64,
    left: i64,
    /// When it is due. A dead job is never due.
    next: Option<String>,
    error: Option<String>,
}

fn json(jobs: &[Listed]) -> String {
    serde_json::json!({ "jobs": jobs }).to_string() + "\n"
}

async fn list(core: &Core, states: &[i32], as_json: bool) -> Result<String, Error> {
    let states: Vec<i64> = states.iter().map(|state| i64::from(*state)).collect();
    let dead = states == [i64::from(DEAD)];
    let rows = core.run(LIST, &[states.into(), SHOWN.into()]).await?.rows()?;
    let mut text = String::new();
    let mut listed = Vec::new();
    for row in &rows {
        let error: Option<String> = row.get(ERROR)?;
        let due: Time = row.get(RUN_AT)?;
        let due = due_text(due);
        if as_json {
            listed.push(Listed {
                id: row.get(ID)?,
                name: row.get(NAME)?,
                state: word(row.get(STATE)?),
                tries: row.get(ATTEMPT)?,
                left: row.get(LEFT)?,
                next: due.filter(|_| !dead),
                error,
            });
            continue;
        }
        // Writing into a String cannot fail.
        let _ = write!(
            text,
            "{}  {}  {}  tries {} left {}  due {}",
            row.get::<String>(ID)?,
            row.get::<String>(NAME)?,
            word(row.get(STATE)?),
            row.get::<i64>(ATTEMPT)?,
            row.get::<i64>(LEFT)?,
            due.unwrap_or_default(),
        );
        if let Some(error) = error {
            let _ = write!(text, "  {error}");
        }
        if let Some(message) = row.get::<Option<String>>(MESSAGE)?.filter(|_| dead) {
            let _ = write!(text, ": {}", message.replace('\n', " "));
        }
        text.push('\n');
    }
    if as_json {
        return Ok(json(&listed));
    }
    if rows.is_empty() {
        text.push_str("no jobs\n");
    }
    Ok(text)
}

/// Until the engine cancels the command, at a signal to stop. A process has one
/// runner: the one that `jobs.ready/1` started, or else this command's own.
async fn runs(core: Arc<Core>, host: AsyncHost, asked: Option<usize>) -> Result<(i64, String), Error> {
    if core.started.get().is_some() {
        if let Some(places) = asked {
            core.places.store(places, Ordering::Relaxed);
        }
        let stop = host.stopping();
        core.ended.notified().await;
        // At a stop of the app the runner ends by itself: that is no fault.
        let stopped = tokio::select! {
            biased;
            () = stop => true,
            () = std::future::ready(()) => false,
        };
        return Ok(match stopped {
            true => (0, String::new()),
            false => (1, "the runner stopped; the log says why\n".into()),
        });
    }
    let jobs = Arc::clone(core.registry().await?);
    core.engine_work()?;
    core.places.store(asked.unwrap_or(OWN_PLACES), Ordering::Relaxed);
    // The command is no task of the module's own, so it says that a stop waits for it.
    let _hold = v2_sdk::hold();
    run::serve(core, jobs, host).await;
    Ok((0, String::new()))
}

fn changed(count: i64, done: &str, none: &str) -> (i64, String) {
    if count > 0 { (0, format!("{done}\n")) } else { (1, format!("{none}\n")) }
}

async fn of_saga(core: &Core, id: &str) -> Result<Option<String>, Error> {
    if ids::marked(id) { saga::command::of_job(core, id).await } else { Ok(None) }
}

/// Removes a job. One of a batch counts as failed there, in the same transaction.
async fn drop_job(core: &Core, id: &str) -> Result<i64, Error> {
    if !ids::marked(id) {
        return core.run(DROP, &[id.into()]).await?.count();
    }
    let transaction = core.begin().await?;
    let count = core.run_in(Some(transaction.id()), DROP, &[id.into()]).await?.count()?;
    let mut batch = None;
    if count == 1 {
        let dropped = Ended::Dead { class: "Dropped", text: "removed by hand" };
        batch = follow::follow(core, transaction.id(), id, dropped).await?;
    }
    transaction.commit().await?;
    if let Some(batch) = batch {
        batch::end::try_close(core, &batch).await;
    }
    Ok(count)
}

async fn carry_out(core: Arc<Core>, host: AsyncHost, order: Order) -> Result<(i64, String), Error> {
    Ok(match order {
        Order::Run(places) => runs(core, host, places).await?,
        Order::List(as_json) => (0, list(&core, &[WAITING, READY, RUNNING], as_json).await?),
        Order::Dead(as_json) => (0, list(&core, &[DEAD], as_json).await?),
        Order::Retry(id) => {
            if let Some(saga) = of_saga(&core, &id).await? {
                return Ok((1, format!("this job belongs to saga {saga}. Use `vector2 jobs sagas retry {saga}`\n")));
            }
            let count = core.run(RETRY, &[id.into()]).await?.count()?;
            changed(count, "the job runs again", "no dead job has this id")
        }
        Order::Sagas => (0, saga::command::list(&core).await?),
        Order::SagaRetry(id) => {
            let count = i64::from(saga::command::retry(&core, &id).await?);
            changed(count, "the saga goes on", "no stopped saga has this id")
        }
        Order::RetryAll(name) => {
            // Only the jobs that are dead now, so a job that dies again stays.
            let before = Time::now();
            let mut all = 0;
            loop {
                let count = core.run(RETRY_ALL, &[name.as_str().into(), before.into(), BLOCK.into()]).await?.count()?;
                all += count;
                if count < BLOCK {
                    break;
                }
            }
            (0, format!("{all} jobs run again\n"))
        }
        Order::Drop(id) => {
            if let Some(saga) = of_saga(&core, &id).await? {
                return Ok((1, format!("this job belongs to saga {saga}, which has not ended. It cannot be dropped\n")));
            }
            let count = drop_job(&core, &id).await?;
            changed(count, "the job is removed", "no job with this id can be removed; a running one cannot")
        }
    })
}

pub(crate) fn command(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let host = call.host().clone();
    let asked = call.args().and_then(|args| Ok((texts(&args, 2)?, args.text(3)?.to_owned())));
    Box::pin(async move {
        let (words, flavor) = asked?;
        let (exit, text) = match parse(&words, &flavor) {
            Ok(order) => match carry_out(core.clone(), host, order).await {
                Ok(done) => done,
                // Without the tables, say what to run, as the start does.
                Err(error) => {
                    crate::start::tables(&core).await?;
                    return Err(error);
                }
            },
            Err(usage) => (2, usage),
        };
        Ok(Reply::Value(Val::list([Val::Int(exit), Val::Text(text)])))
    })
}

/// The due time as the list shows it: whole seconds, in UTC.
fn due_text(due: Time) -> Option<String> {
    jiff::Timestamp::from_microsecond(due.0).ok().map(|at| at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod due_tests {
    use super::{Time, due_text};

    #[test]
    fn a_due_time_is_written_in_whole_seconds() {
        for (micros, wanted) in [
            (0, "1970-01-01T00:00:00Z"),
            (1_835_395_200_999_999, "2028-02-29T00:00:00Z"),
            (-1, "1969-12-31T23:59:59Z"),
        ] {
            assert_eq!(due_text(Time(micros)).as_deref(), Some(wanted), "{micros}");
        }
        assert_eq!(due_text(Time(i64::MAX)), None);
    }
}
