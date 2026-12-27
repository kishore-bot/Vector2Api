//! Stores a batch with its jobs, in one transaction: that of the command, or one
//! of its own.

use v2_db_use::{Param, Time};
use v2_sdk::Error;

use crate::add::{NewJob, checked, refused, room, turn};
use crate::ask::{allowed, fits, known, names_of};
use crate::core::Core;
use crate::duration::whole;
use crate::ids;
use crate::registry::{Job, Registry};
use crate::state::{READY, WAITING};
use crate::store::batches::{BATCH_BY_KEY, BATCH_OPEN, LOOKED};
use crate::store::blocks::{ADD_BLOCK, BLOCK};
use crate::store::tables::ID;

/// The most jobs of one batch: each is a row of its own, added in one transaction.
pub(crate) const MOST_ITEMS: usize = 10_000;
/// A block ends early at this many bytes of text, to stay under the limit of
/// one statement.
const BLOCK_BYTES: usize = 4 * 1024 * 1024;

pub(crate) struct NewBatch {
    pub(crate) name: String,
    /// The input of each job.
    pub(crate) inputs: Vec<Vec<u8>>,
    pub(crate) after: f64,
    pub(crate) key: Option<String>,
    /// The job that runs when all have ended.
    pub(crate) then: Option<String>,
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
}

/// The `then` job: its name, the parameter that takes the numbers, its tries and
/// its priority.
type Then = (String, String, i64, i64);

fn then_of(registry: &Registry, batch: &NewBatch) -> Result<Then, Error> {
    let Some(name) = &batch.then else { return Ok((String::new(), String::new(), 1, 0)) };
    let job = known(registry, name)?;
    allowed(&job.name, job.allow.as_deref(), &batch.permissions)?;
    match job.parameters.as_slice() {
        [parameter] => Ok((job.name.clone(), parameter.clone(), job.retries + 1, job.priority)),
        _ => Err(refused(format!("then={} takes one parameter, of the type BatchEnd", job.name))),
    }
}

/// The input of the job of each item, after the checks of `later`.
fn inputs_of(core: &Core, job: &Job, batch: &mut NewBatch) -> Result<Vec<String>, Error> {
    if batch.inputs.len() > MOST_ITEMS {
        return Err(refused(format!(
            "a batch holds up to {MOST_ITEMS} jobs. Make several batches, or let one job take a part of the list"
        )));
    }
    let inputs = std::mem::take(&mut batch.inputs);
    let mut made = Vec::with_capacity(inputs.len());
    for input in inputs {
        fits(job, &names_of(&job.name, &input)?)?;
        let new = NewJob {
            name: job.name.clone(),
            tenant: batch.tenant.clone(),
            user: batch.user.clone(),
            permissions: batch.permissions.clone(),
            limited: batch.limited,
            input,
            after: batch.after,
            key: None,
            tries: job.retries + 1,
            priority: job.priority,
            scheduled: false,
            binary: false,
            id: None,
            internal: false,
        };
        made.push(checked(core, &new)?.0);
    }
    Ok(made)
}

/// The id of the batch that is open under this key.
async fn open_under(core: &Core, transaction: i64, dedupe: &str) -> Result<Option<String>, Error> {
    let rows = core.run_in(Some(transaction), BATCH_BY_KEY, &[dedupe.into()]).await?.rows()?;
    rows.first().map(|row| row.get(ID)).transpose()
}

/// Stores the batch in `transaction` and gives its id.
pub(crate) async fn create(core: &Core, transaction: i64, mut batch: NewBatch) -> Result<String, Error> {
    let registry = core.registry().await?;
    let job = known(registry, &batch.name)?;
    allowed(&job.name, job.allow.as_deref(), &batch.permissions)?;
    let (then, parameter, tries, priority) = then_of(registry, &batch)?;
    let jobs = inputs_of(core, job, &mut batch)?;

    let id = ids::uuid()?;
    let dedupe = batch.key.as_ref().map_or_else(|| id.clone(), |key| ids::dedupe(&batch.tenant, &job.name, key));
    if batch.key.is_some()
        && let Some(open) = open_under(core, transaction, &dedupe).await?
    {
        return Ok(open);
    }
    let total = i64::try_from(jobs.len()).unwrap_or(i64::MAX);
    room(core, Some(transaction), &batch.tenant, total).await?;
    let values: [Param; 12] = [
        id.as_str().into(),
        job.name.as_str().into(),
        batch.tenant.as_str().into(),
        batch.user.as_str().into(),
        batch.permissions.join(" ").into(),
        batch.limited.into(),
        total.into(),
        then.into(),
        parameter.into(),
        tries.into(),
        priority.into(),
        dedupe.as_str().into(),
    ];
    let (opened, new) = core.run_in(Some(transaction), BATCH_OPEN, &values).await?.put()?;
    if !new {
        // Another caller opened the batch of this key just now.
        return opened.get(ID);
    }
    let after = whole(batch.after);
    let delayed = after > 0;
    let first = turn(core, Some(transaction), &batch.tenant, -job.priority, delayed).await?;
    // When the jobs are due, by the clock of the database.
    let opened_at: Time = opened.get(LOOKED)?;
    let run_at = Time(opened_at.0.saturating_add(after.saturating_mul(1_000_000)));
    let permissions = batch.permissions.join(" ");
    let mut block = Block::default();
    for (item, input) in (0_i64..).zip(jobs) {
        let member = ids::member()?;
        block.bytes += input.len() + permissions.len();
        let turn = first.saturating_add(item);
        block.jobs.push(vec![member.as_str().into(), member.as_str().into(), input.into(), turn.into()]);
        block.members.push(vec![member.into(), item.into()]);
        if block.jobs.len() < BLOCK as usize && block.bytes < BLOCK_BYTES && item + 1 < total {
            continue;
        }
        let full = std::mem::take(&mut block);
        let values: [Param; 12] = [
            full.jobs.into(),
            job.name.as_str().into(),
            batch.tenant.as_str().into(),
            batch.user.as_str().into(),
            permissions.as_str().into(),
            batch.limited.into(),
            i64::from(if delayed { WAITING } else { READY }).into(),
            (-job.priority).into(),
            (job.retries + 1).into(),
            run_at.into(),
            full.members.into(),
            id.as_str().into(),
        ];
        core.run_in(Some(transaction), ADD_BLOCK, &values).await?;
    }
    if total == 0 {
        crate::batch::end::close_in(core, transaction, &id).await?;
    }
    Ok(id)
}

/// The rows that go to the database in one call.
#[derive(Default)]
struct Block {
    jobs: Vec<Vec<Param>>,
    members: Vec<Vec<Param>>,
    /// The bytes of the inputs and permissions: large ones make a smaller block.
    bytes: usize,
}
