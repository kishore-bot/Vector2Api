//! Runs the method of a stored call, from its job.

use serde_json::{Map, Value, json};
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::db::{HANDLE, RUN_AGAIN};
use crate::errors::odd;
use crate::incoming::shape;
use crate::repo::Repo;

/// Seconds for one run of a method: well under the lease of its job.
const DEADLINE: i64 = 60;

/// How a job ends.
pub(crate) enum End {
    Done,
    Retry(String, String),
    /// It can never work. The call stays stored.
    Dead(String, String),
}

/// The job of a call: the row, the path of the webhook, and the `Delivery`.
pub(crate) fn input(row: &str, path: &str, id: &str, kind: &str) -> String {
    json!({"row": row, "path": path, "id": id, "kind": kind}).to_string()
}

fn lost(class: &str, text: impl Into<String>) -> End {
    End::Dead(class.to_owned(), text.into())
}

pub(crate) async fn handle(core: &Core, job: &str, tenant: &str, input: &[u8]) -> Result<End, Error> {
    let asked: Value = serde_json::from_slice(input).unwrap_or(Value::Null);
    let text = |key: &str| asked.get(key).and_then(Value::as_str);
    let (Some(row), Some(path), Some(id), Some(kind)) = (text("row"), text("path"), text("id"), text("kind")) else {
        return Ok(lost("bad_job", "the job names no call"));
    };
    let Some(hook) = core.hooks().and_then(|plan| plan.get(path)) else {
        // Maybe another version of the app still has it.
        return Ok(End::Retry("no_webhook".into(), format!("no @webhook has the path {path}")));
    };
    let Some(body) = core.received(tenant, row).await? else {
        return Ok(lost("gone", "the stored call was removed"));
    };
    let declared = &hook.declared;
    let event = serde_json::from_str(&body).map_err(|_| String::from("no JSON"));
    let event = match event.and_then(|event| shape::fit(&declared.schema, event, "")) {
        Ok(event) => event,
        Err(why) => return Ok(lost("E_VALIDATION", why)),
    };
    let mut arguments = Map::new();
    arguments.insert(declared.event.clone(), event);
    if let Some(parameter) = &declared.delivery {
        arguments.insert(parameter.clone(), json!({"id": id, "kind": kind}));
    }
    let arguments = Value::Object(arguments).to_string();
    let tenant_value = if tenant.is_empty() { Val::Null } else { Val::from(tenant) };
    // [number, tenant, user, permissions, input, seconds, id, limited]
    let call = Val::list([
        Val::Int(declared.number),
        tenant_value,
        Val::Null,
        Val::list([]),
        Val::Bytes(arguments.into_bytes()),
        Val::Int(DEADLINE),
        Val::from(job),
        Val::Bool(false),
    ]);
    match core.work()?.ask(call).await {
        Ok(Reply::Value(Val::List(answer))) => match answer.first() {
            Some(Val::Int(200..=299)) => Ok(End::Done),
            // The body of the answer may hold data, so it is not stored.
            Some(Val::Int(status)) => Ok(End::Retry("failed".into(), format!("{} answered {status}", declared.name))),
            _ => Err(odd("engine.work/1")),
        },
        Ok(_) => Err(odd("engine.work/1")),
        Err(error) => match error.code() {
            // Nothing ran, so it must not cost a try: a new job first, then this one ends.
            "E_UNAVAILABLE" | "unavailable" | "no_answer" | "E_ROLES_UNREAD" => {
                core.put_job(HANDLE, tenant, input.to_vec(), RUN_AGAIN, None).await?;
                Ok(End::Done)
            }
            "E_VALIDATION" | "E_FORBIDDEN" | "E_NOT_FOUND" => Ok(lost(error.code(), error.message())),
            code => Ok(End::Retry(code.to_owned(), format!("{} could not be run", declared.name))),
        },
    }
}
