//! `jobs.saga_start/1`, what `.start(...)` on the first step of a saga calls.
//!
//! `[Class.method, input BYTES, key or NULL, asker, transaction or NULL]` -> the
//! id of the saga. The saga is stored with the data of the command.

use std::sync::Arc;

use serde_json::{Map, Value};
use v2_db_use::Param;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::add::{NewJob, add, refused, room};
use crate::ask::{allowed, fits, names_of};
use crate::batch::ask::{Asker, asker};
use crate::core::Core;
use crate::external::{optional, transaction};
use crate::ids;
use crate::saga::Part;
use crate::saga::advance::job_for;
use crate::state::SAGA_RUNNING;
use crate::store::sagas::{SAGA_BY_KEY, SAGA_OPEN};
use crate::store::tables::ID;

struct Start {
    name: String,
    input: Vec<u8>,
    key: Option<String>,
    who: Asker,
}

fn read(args: &Args<'_>) -> Result<(Start, Option<i64>), Error> {
    let start = Start {
        name: args.text(0)?.to_owned(),
        input: args.bytes(1)?.to_vec(),
        key: optional(args, 2)?.map(str::to_owned),
        who: asker(args, 3)?,
    };
    Ok((start, transaction(args, 4)?))
}

async fn under(core: &Core, transaction: i64, dedupe: &str) -> Result<Option<String>, Error> {
    let rows = core.run_in(Some(transaction), SAGA_BY_KEY, &[dedupe.into()]).await?.rows()?;
    rows.first().map(|row| row.get(ID)).transpose()
}

async fn started(core: &Core, transaction: i64, start: Start) -> Result<String, Error> {
    let registry = core.registry().await?;
    let first = registry.get(&start.name).filter(|job| job.name == start.name);
    let first = first.filter(|job| matches!(job.part, Part::Step { index: 0, .. }));
    let class = start.name.split_once('.').map_or("", |(class, _)| class);
    let (Some(first), Some(saga)) = (first, registry.saga(class)) else {
        return Err(refused(format!("{} is not the first step of a saga. Start it there", start.name)));
    };
    // Every step and undo runs for this caller, so each is asked about now.
    for name in saga.steps.iter().flat_map(|step| std::iter::once(&step.job).chain(&step.undo)) {
        if let Some(job) = registry.get(name) {
            allowed(&job.name, job.allow.as_deref(), &start.who.permissions)?;
        }
    }
    fits(first, &names_of(&first.name, &start.input)?)?;
    if start.input.len() > core.settings.max_input {
        let message = format!("the input of {class} is over [jobs] max_input. Pass the id of stored data");
        return Err(Error::refused("E_TOO_LARGE", message));
    }
    if start.key.as_ref().is_some_and(|key| key.is_empty() || key.len() > 1024) {
        return Err(refused("a key has from 1 to 1024 bytes"));
    }
    let id = ids::uuid()?;
    let tenant = &start.who.tenant;
    let dedupe = start.key.as_ref().map_or_else(|| id.clone(), |key| ids::dedupe(tenant, &format!("saga:{class}"), key));
    if start.key.is_some()
        && let Some(open) = under(core, transaction, &dedupe).await?
    {
        return Ok(open);
    }
    room(core, Some(transaction), tenant, 1).await?;
    let input: Map<String, Value> = serde_json::from_slice(&start.input).map_err(|_| refused("the input is no JSON"))?;
    let (sent, priority) = job_for(registry, &first.name, &input, &Map::new())?;
    let permissions = start.who.permissions.join(" ");
    let values: [Param; 16] = [
        id.as_str().into(),
        class.into(),
        tenant.as_str().into(),
        start.who.user.as_str().into(),
        permissions.into(),
        start.who.limited.into(),
        Value::Object(input).to_string().into(),
        saga.shape.as_str().into(),
        "{}".into(),
        i64::from(SAGA_RUNNING).into(),
        0_i64.into(),
        sent.job.as_str().into(),
        sent.call.as_str().into(),
        sent.input.as_str().into(),
        sent.tries.into(),
        dedupe.as_str().into(),
    ];
    let (opened, new) = core.run_in(Some(transaction), SAGA_OPEN, &values).await?.put()?;
    if !new {
        return opened.get(ID);
    }
    let job = NewJob {
        name: sent.call,
        tenant: start.who.tenant,
        user: start.who.user,
        permissions: start.who.permissions,
        limited: start.who.limited,
        input: sent.input.into_bytes(),
        after: 0.0,
        key: None,
        tries: sent.tries,
        priority,
        scheduled: false,
        binary: false,
        id: Some(sent.job),
        internal: true,
    };
    add(core, Some(transaction), job).await?;
    Ok(id)
}

pub(crate) fn saga_start(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&args));
    Box::pin(async move {
        let (start, outer) = asked?;
        let id = match outer {
            Some(number) => started(&core, number, start).await?,
            None => {
                let own = core.begin().await?;
                let id = started(&core, own.id(), start).await?;
                own.commit().await?;
                id
            }
        };
        core.wake.notify_one();
        Ok(Reply::Value(Val::Text(id)))
    })
}
