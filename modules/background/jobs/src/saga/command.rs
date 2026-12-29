//! The sagas in `vector2 jobs`: the list, the retry of a stopped one, and what
//! the other commands may not do to their jobs. No list shows an input or an
//! answer.

use std::fmt::Write;

use v2_sdk::Error;

use crate::add::{NewJob, add};
use crate::core::Core;
use crate::ids;
use crate::registry::Registry;
use crate::saga::advance::changed_text;
use crate::state::{SAGA_RUNNING, SAGA_STUCK, SAGA_UNDOING};
use crate::store::admin::REVIVE;
use crate::store::sagas::*;
use crate::store::tables::{ERROR, ID, LIMITED, MESSAGE, NAME, PERMS, STATE, TENANT, USER};

const SHOWN: i64 = 100;
/// The most running sagas that are checked for a changed class at once.
const CHECKED: i64 = 500;

fn word(state: i64) -> &'static str {
    match i32::try_from(state) {
        Ok(SAGA_RUNNING) => "running",
        Ok(SAGA_UNDOING) => "undoing",
        Ok(SAGA_STUCK) => "stopped",
        _ => "?",
    }
}

async fn open_sagas(core: &Core, states: &[i32], most: i64) -> Result<Vec<v2_db_use::Row>, Error> {
    let states: Vec<i64> = states.iter().map(|state| i64::from(*state)).collect();
    core.run(SAGA_LIST, &[states.into(), most.into()]).await?.rows()
}

pub(crate) async fn list(core: &Core) -> Result<String, Error> {
    let rows = open_sagas(core, &[SAGA_STUCK, SAGA_UNDOING, SAGA_RUNNING], SHOWN).await?;
    let mut text = String::new();
    for row in &rows {
        // Writing into a String cannot fail.
        let _ = write!(
            text,
            "{}  {}  {}  at {}",
            row.get::<String>(ID)?,
            row.get::<String>(NAME)?,
            word(row.get(STATE)?),
            row.get::<String>(CALL)?,
        );
        if let Some(class) = row.get::<Option<String>>(ERROR)? {
            let message: Option<String> = row.get(MESSAGE)?;
            let _ = write!(text, "  {class}: {}", message.unwrap_or_default().replace('\n', " "));
        }
        text.push('\n');
    }
    if rows.is_empty() {
        text.push_str("no sagas run or wait\n");
    }
    Ok(text)
}

/// Runs the job of a stopped saga again, with the same id. False: no stopped
/// saga has this id.
pub(crate) async fn retry(core: &Core, id: &str) -> Result<bool, Error> {
    if !ids::is_uuid(id) {
        return Ok(false);
    }
    let transaction = core.begin().await?;
    let rows = core.run_in(Some(transaction.id()), SAGA_GET, &[id.into()]).await?.rows()?;
    let Some(row) = rows.first() else { return Ok(false) };
    if row.get::<i64>(STATE)? != i64::from(SAGA_STUCK) {
        return Ok(false);
    }
    let job: String = row.get(JOB)?;
    let was: i64 = row.get(WAS)?;
    let values = [id.into(), i64::from(SAGA_STUCK).into(), job.as_str().into(), was.into()];
    if core.run_in(Some(transaction.id()), SAGA_RESUME, &values).await?.count()? == 0 {
        return Ok(false);
    }
    if core.run_in(Some(transaction.id()), REVIVE, &[job.as_str().into()]).await?.count()? == 0 {
        // The row of the job was removed after keep_dead: the same one is made again.
        let permissions: String = row.get(PERMS)?;
        let sent: String = row.get(SENT)?;
        let again = NewJob {
            name: row.get(CALL)?,
            tenant: row.get(TENANT)?,
            user: row.get(USER)?,
            permissions: permissions.split_whitespace().map(str::to_owned).collect(),
            limited: row.get(LIMITED)?,
            input: sent.into_bytes(),
            after: 0.0,
            key: None,
            tries: row.get(JOB_TRIES)?,
            priority: 0,
            scheduled: false,
            binary: false,
            id: Some(job),
            internal: true,
        };
        add(core, Some(transaction.id()), again).await?;
    }
    transaction.commit().await?;
    core.wake.notify_one();
    Ok(true)
}

/// The id of the saga whose job this is, if it has not ended.
pub(crate) async fn of_job(core: &Core, job: &str) -> Result<Option<String>, Error> {
    let rows = core.run(SAGA_OF_JOB, &[job.into()]).await?.rows()?;
    let Some(row) = rows.first() else { return Ok(None) };
    let state = i32::try_from(row.get::<i64>(STATE)?).unwrap_or(SAGA_STUCK);
    matches!(state, SAGA_RUNNING | SAGA_UNDOING | SAGA_STUCK).then(|| row.get(ID)).transpose()
}

/// Says which running sagas do not go on because their class changed. A job of
/// a renamed step is taken by nothing, so this is where its saga is named.
pub(crate) async fn report_changed(core: &Core, jobs: &Registry) -> Result<(), Error> {
    for row in open_sagas(core, &[SAGA_RUNNING, SAGA_UNDOING], CHECKED).await? {
        let name: String = row.get(NAME)?;
        let shape: String = row.get(SHAPE)?;
        if jobs.saga(&name).is_none_or(|saga| saga.shape != shape) {
            let id: String = row.get(ID)?;
            core.warn(&format!("jobs: saga {id} waits: {}", changed_text(&name)));
        }
    }
    Ok(())
}
