//! Adds a job: the limits, the key against double jobs and the fair order.
//!
//! The order of the queue is priority, then `turn`, then age. `turn` is the fair
//! share of the tenants: a new job gets one more than the last waiting job of its
//! tenant, and never less than the job at the head of the queue. So the tenants
//! take turns, and one tenant with a million jobs does not stop the others.

use v2_db_use::{Fun, Param, Reason, reason};
use v2_sdk::Error;

use crate::core::Core;
use crate::duration::whole;
use crate::ids;
use crate::state::{READY, WAITING};
use crate::store::add::{ADD, BY_DEDUPE, HEAD, LAST, WAITING_OF};
use crate::store::tables::{ID, TURN};

/// The longest delay: a year, as in 1.0.0.
pub(crate) const MAX_AFTER: f64 = 365.0 * 86400.0;
/// The tenant is indexed, so MySQL holds 255 of it; the engine takes 256.
const MOST_TEXT: usize = 255;

pub(crate) struct NewJob {
    pub(crate) name: String,
    /// "" for none.
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    /// Asked for with a limited credential, such as an API key.
    pub(crate) limited: bool,
    pub(crate) input: Vec<u8>,
    /// Seconds before it may run.
    pub(crate) after: f64,
    pub(crate) key: Option<String>,
    pub(crate) tries: i64,
    pub(crate) priority: i64,
    pub(crate) scheduled: bool,
    /// Store the input as base64: it may be any bytes.
    pub(crate) binary: bool,
}

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// The values of `ADD`, after the checks that need no database.
fn checked(core: &Core, job: &NewJob) -> Result<(String, String), Error> {
    if job.input.len() > core.settings.max_input {
        return Err(Error::refused(
            "E_TOO_LARGE",
            format!(
                "the input of {} is over {} bytes. Pass the id of stored data, or raise [jobs] max_input",
                job.name, core.settings.max_input
            ),
        ));
    }
    if job.tenant.len() > MOST_TEXT || job.user.len() > MOST_TEXT {
        return Err(refused("the tenant and the user of a job are at most 255 bytes"));
    }
    if !(0.0..=MAX_AFTER).contains(&job.after) {
        return Err(refused("after must be a delay up to 365 days"));
    }
    if job.key.as_ref().is_some_and(|key| key.is_empty() || key.len() > 1024) {
        return Err(refused("a key has from 1 to 1024 bytes"));
    }
    let input = if job.binary {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&job.input)
    } else {
        match std::str::from_utf8(&job.input) {
            Ok(text) if !text.contains('\0') => text.to_owned(),
            _ => return Err(refused("the input of a job is JSON text")),
        }
    };
    let permissions = job.permissions.join(" ");
    Ok((input, permissions))
}

/// The turn of a new job: see the text above. A delayed job also counts the
/// delayed ones of its tenant, so that a delayed bulk does not all come first
/// when it is due. A job for now does not: it must not queue behind next week.
async fn turn(core: &Core, transaction: Option<i64>, tenant: &str, rank: i64, delayed: bool) -> Result<i64, Error> {
    let first = |fun: Fun, args: Vec<Param>| async move {
        let rows = core.run_in(transaction, fun, &args).await?.rows()?;
        rows.first().map(|row| row.get::<i64>(TURN)).transpose()
    };
    let head = first(HEAD, vec![rank.into()]).await?.unwrap_or(0);
    let mut last = first(LAST, vec![i64::from(READY).into(), tenant.into(), rank.into()]).await?;
    if delayed {
        last = last.max(first(LAST, vec![i64::from(WAITING).into(), tenant.into(), rank.into()]).await?);
    }
    Ok(last.map_or(head, |last| head.max(last.saturating_add(1))))
}

/// Adds the job and gives its id, or the id of the one that waits with this key.
///
/// The limit of waiting jobs counts before it adds, so adds at the same moment may
/// pass it by a few.
pub(crate) async fn add(core: &Core, transaction: Option<i64>, job: NewJob) -> Result<String, Error> {
    let (input, permissions) = checked(core, &job)?;
    let id = ids::uuid()?;
    let dedupe = job.key.as_ref().map_or_else(|| id.clone(), |key| ids::dedupe(&job.tenant, &job.name, key));
    let waiting = core.run_in(transaction, WAITING_OF, &[job.tenant.as_str().into()]).await?.count()?;
    if !job.scheduled && waiting >= core.settings.max_waiting {
        if job.key.is_some() {
            let rows = core.run_in(transaction, BY_DEDUPE, &[dedupe.as_str().into()]).await?.rows()?;
            if let Some(row) = rows.first() {
                return row.get(ID);
            }
        }
        return Err(Error::refused(
            "E_UNAVAILABLE",
            format!(
                "this tenant has {waiting} waiting jobs, the most allowed. Wait, or raise [jobs] max_waiting"
            ),
        ));
    }
    let rank = -job.priority;
    let after = whole(job.after);
    let turn = turn(core, transaction, &job.tenant, rank, after > 0).await?;
    let state = if after > 0 { WAITING } else { READY };
    let values: [Param; 15] = [
        id.as_str().into(),
        job.name.as_str().into(),
        job.tenant.as_str().into(),
        job.user.as_str().into(),
        permissions.into(),
        input.into(),
        job.binary.into(),
        i64::from(state).into(),
        rank.into(),
        turn.into(),
        after.into(),
        job.tries.into(),
        dedupe.as_str().into(),
        job.scheduled.into(),
        job.limited.into(),
    ];
    match core.run_in(transaction, ADD, &values).await {
        Ok(answer) => {
            let (row, _) = answer.put()?;
            core.wake.notify_one();
            row.get(ID)
        }
        // Outside a transaction of the caller a lost race can be run again once.
        Err(error) if transaction.is_none() && reason(&error) == Reason::Busy => {
            let (row, _) = core.run_in(None, ADD, &values).await?.put()?;
            core.wake.notify_one();
            row.get(ID)
        }
        Err(error) => Err(error),
    }
}

