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
use crate::registry::{Job, Registry};
use crate::saga::Part;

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

/// The names in the input of a job, which is a JSON object.
pub(crate) fn names_of(name: &str, input: &[u8]) -> Result<Vec<String>, Error> {
    let Ok(serde_json::Value::Object(given)) = serde_json::from_slice(input) else {
        return Err(refused(format!("the input of {name} is a JSON object")));
    };
    Ok(given.into_iter().map(|(key, _)| key).collect())
}

/// The job of this name in the list of the app.
pub(crate) fn known<'a>(registry: &'a Registry, name: &str) -> Result<&'a Job, Error> {
    let job = registry.get(name).filter(|job| job.name == name);
    let job = job.ok_or_else(|| refused(format!("{name} is no job of this app. Mark the method with @job")))?;
    if job.part != Part::Job {
        return Err(refused(format!(
            "{name} is a part of a saga, which runs it. Start the saga with .start on its first step"
        )));
    }
    Ok(job)
}

/// The names in the input against the parameters, so that a wrong call fails
/// where it was written. The values are checked by the engine when the job runs.
pub(crate) fn fits(job: &Job, given: &[String]) -> Result<(), Error> {
    let name = &job.name;
    let listed = |names: Vec<&str>| names.join(", ");
    let missing = job.required.iter().filter(|needed| !given.contains(needed));
    let missing = listed(missing.map(String::as_str).collect());
    if !missing.is_empty() {
        return Err(refused(format!("{name}.later needs {missing}. Pass each by its name")));
    }
    let unknown = given.iter().filter(|key| !job.parameters.contains(key));
    let unknown = listed(unknown.map(String::as_str).collect());
    if !unknown.is_empty() {
        return Err(refused(format!(
            "{name}.later cannot pass {unknown}: the engine gives a Caller and injected values itself. \
             Remove it, and pass the others by name"
        )));
    }
    Ok(())
}

/// Whether a caller with `permissions` may ask for the job.
pub(crate) fn allowed(name: &str, allow: Option<&str>, permissions: &[String]) -> Result<(), Error> {
    match allow {
        Some(needed) if !permissions.iter().any(|have| have == needed) => {
            Err(Error::refused("E_FORBIDDEN", format!("asking for {name} needs the permission {needed}")))
        }
        _ => Ok(()),
    }
}

/// `[name, LIST of input names, LIST of permissions]` -> NOTHING, or the refusal
/// that `jobs.add/1` would give. For a module that stores a job name now and adds
/// the job later, where a refusal could not be shown to anyone.
pub(crate) fn check(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), texts(&args, 1)?, texts(&args, 2)?)));
    Box::pin(async move {
        let (name, given, permissions) = asked?;
        match core.registry().await {
            Ok(registry) => {
                let job = known(registry, &name)?;
                fits(job, &given)?;
                allowed(&job.name, job.allow.as_deref(), &permissions)?;
            }
            // A start hook runs before the engine lists the jobs of the app.
            Err(error) if error.code() == "unavailable" => {}
            Err(error) => return Err(error),
        }
        Ok(Reply::Nothing)
    })
}

async fn added(core: &Core, asked: Asked) -> Result<String, Error> {
    let (name, retries, priority, allow) = match core.registry().await {
        Ok(registry) => {
            let job = known(registry, &asked.name)?;
            fits(job, &names_of(&job.name, &asked.input)?)?;
            (job.name.clone(), job.retries, job.priority, job.allow.clone())
        }
        // A start hook runs before the engine lists the jobs of the app.
        Err(error) if error.code() == "unavailable" => {
            let Declared { retries, priority, allow } = asked.declared;
            (asked.name, retries, priority, allow)
        }
        Err(error) => return Err(error),
    };
    allowed(&name, allow.as_deref(), &asked.permissions)?;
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
        id: None,
        internal: false,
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

#[cfg(test)]
mod check_tests {
    use super::*;

    fn registry() -> Registry {
        let job = Job {
            number: 0,
            name: "A.a".into(),
            retries: 2,
            deadline: 30,
            concurrency: 1,
            priority: 0,
            allow: None,
            aliases: vec!["A.old".into()],
            schedule: None,
            required: vec!["sender".into()],
            parameters: vec!["sender".into(), "message_id".into()],
            part: Part::Job,
        };
        Registry::of(vec![job]).expect("good")
    }

    #[test]
    fn the_refusals_of_a_job_that_cannot_be_added() {
        let registry = registry();
        let texts = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>();
        let job = known(&registry, "A.a").expect("known");
        assert!(known(&registry, "A.b").is_err());
        assert!(known(&registry, "A.old").is_err(), "an old name takes no new job");
        assert!(fits(job, &texts(&["sender", "message_id"])).is_ok());
        assert!(fits(job, &texts(&["message_id"])).is_err(), "one is missing");
        assert!(fits(job, &texts(&["sender", "more"])).is_err(), "one is unknown");
        assert!(allowed("A.a", None, &[]).is_ok());
        assert!(allowed("A.a", Some("x"), &texts(&["x"])).is_ok());
        assert_eq!(allowed("A.a", Some("x"), &[]).expect_err("no right").code(), "E_FORBIDDEN");
    }
}
