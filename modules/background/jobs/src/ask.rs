//! `jobs.open/1` and `jobs.add/1`, what `.later(...)` of Python calls.
//!
//! `jobs.add/1` `[name, input BYTES, after or NULL, key or NULL, asker,
//! transaction or NULL, [retries, priority, allow or NULL]]` -> the id of the
//! job. `asker` is the cell of the engine, `[handle, tenant, user, permissions,
//! limited]`, or NULL outside a request. The last value is what the mark says:
//! it counts only in a start hook, where the engine does not list the jobs yet.

use std::sync::Arc;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::add::{NewJob, add};
use crate::core::Core;
use crate::duration::seconds;
use crate::external::{optional, texts, transaction};
use crate::registry::Job;

struct Asked {
    name: String,
    input: Vec<u8>,
    after: f64,
    key: Option<String>,
    tenant: String,
    user: String,
    permissions: Vec<String>,
    limited: bool,
    transaction: Option<i64>,
    declared: Declared,
}

/// The options of the mark that an add needs.
struct Declared {
    retries: i64,
    priority: i64,
    allow: Option<String>,
}

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn read(args: &Args<'_>) -> Result<Asked, Error> {
    let after = match args.to_val() {
        Val::List(items) => items.get(2).filter(|value| **value != Val::Null).map_or(Some(0.0), seconds),
        _ => None,
    };
    let (tenant, user, permissions, limited) = if args.is_null(4) {
        (String::new(), String::new(), Vec::new(), false)
    } else {
        let asker = args.list(4)?;
        (asker.text(1)?.to_owned(), asker.text(2)?.to_owned(), texts(&asker, 3)?, asker.bool(4)?)
    };
    Ok(Asked {
        name: args.text(0)?.to_owned(),
        input: args.bytes(1)?.to_vec(),
        after: after.ok_or_else(|| refused("set after to a delay such as \"10m\", up to 365 days"))?,
        key: optional(args, 3)?.map(str::to_owned),
        tenant,
        user,
        permissions,
        limited,
        transaction: transaction(args, 5)?,
        declared: declared(args)?,
    })
}

fn declared(args: &Args<'_>) -> Result<Declared, Error> {
    let list = args.list(6)?;
    let (retries, priority) = (list.int(0)?, list.int(1)?);
    if !(0..=20).contains(&retries) || !(-100..=100).contains(&priority) {
        return Err(refused("retries are from 0 to 20 and the priority from -100 to 100"));
    }
    let allow = if list.is_null(2) { None } else { Some(list.text(2)?.to_owned()) };
    Ok(Declared { retries, priority, allow })
}

/// The names in the input against the parameters, so that a wrong call fails
/// where it was written. The values are checked by the engine when the job runs.
fn fits(job: &Job, input: &[u8]) -> Result<(), Error> {
    let name = &job.name;
    let Ok(serde_json::Value::Object(given)) = serde_json::from_slice(input) else {
        return Err(refused(format!("the input of {name} is a JSON object")));
    };
    let listed = |names: Vec<&str>| names.join(", ");
    let missing = job.required.iter().filter(|needed| !given.contains_key(*needed));
    let missing = listed(missing.map(String::as_str).collect());
    if !missing.is_empty() {
        return Err(refused(format!("{name}.later needs {missing}. Pass each by its name")));
    }
    let unknown = given.keys().filter(|key| !job.parameters.contains(key));
    let unknown = listed(unknown.map(String::as_str).collect());
    if !unknown.is_empty() {
        return Err(refused(format!(
            "{name}.later cannot pass {unknown}: the engine gives a Caller and injected values itself. \
             Remove it, and pass the others by name"
        )));
    }
    Ok(())
}

async fn added(core: &Core, asked: Asked) -> Result<String, Error> {
    let (name, retries, priority, allow) = match core.registry().await {
        Ok(registry) => {
            let job = registry.get(&asked.name).filter(|job| job.name == asked.name).ok_or_else(|| {
                refused(format!("{} is no job of this app. Mark the method with @job", asked.name))
            })?;
            fits(job, &asked.input)?;
            (job.name.clone(), job.retries, job.priority, job.allow.clone())
        }
        // A start hook runs before the engine lists the jobs of the app.
        Err(error) if error.code() == "unavailable" => {
            let Declared { retries, priority, allow } = asked.declared;
            (asked.name, retries, priority, allow)
        }
        Err(error) => return Err(error),
    };
    if let Some(needed) = &allow
        && !asked.permissions.iter().any(|have| have == needed)
    {
        return Err(Error::refused("E_FORBIDDEN", format!("asking for {name} needs the permission {needed}")));
    }
    let new = NewJob {
        name,
        tenant: asked.tenant,
        user: asked.user,
        permissions: asked.permissions,
        limited: asked.limited,
        input: asked.input,
        after: asked.after,
        key: asked.key,
        tries: retries + 1,
        priority,
        scheduled: false,
        binary: false,
    };
    add(core, asked.transaction, new).await
}

pub(crate) fn later(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&args));
    Box::pin(async move { Ok(Reply::Value(Val::Text(added(&core, asked?).await?))) })
}

/// `[]` -> the database entry of the jobs, with the tables loaded, so that Python
/// can begin its transaction on it.
pub(crate) fn open(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Value(Val::Text(core.settings.database.clone())))
    })
}
