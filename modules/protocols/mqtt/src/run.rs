//! Runs the method of a stored message, from its job.

use serde_json::{Map, Value, json};
use v2_sdk::{Error, Reply, Val};

use crate::app::{App, odd};
use crate::shape;

/// Seconds for one run of a method: well under the lease of its job.
const DEADLINE: i64 = 60;
/// Seconds until a run that could not start is tried again.
const RUN_AGAIN: i64 = 5;

/// How a job ends.
pub(crate) enum End {
    Done,
    Retry(String, String),
    /// It can never work. The message stays stored.
    Dead(String, String),
}

fn lost(class: &str, text: impl Into<String>) -> End {
    End::Dead(class.to_owned(), text.into())
}

pub(crate) async fn handle(app: &App, job: &str, tenant: &str, input: &[u8]) -> Result<End, Error> {
    let Ok(Value::Object(mut asked)) = serde_json::from_slice::<Value>(input) else {
        return Ok(lost("bad_job", "the job holds no message"));
    };
    let data = asked.remove("data").unwrap_or(Value::Null);
    let text = |key: &str| asked.get(key).and_then(Value::as_str);
    let flag = |key: &str| asked.get(key).and_then(Value::as_bool).unwrap_or(false);
    let (Some(filter), Some(topic), Some(id)) = (text("filter"), text("topic"), text("id")) else {
        return Ok(lost("bad_job", "the job names no message"));
    };
    let Some(method) = app.planned.plan().and_then(|plan| plan.numbered(filter)) else {
        // Maybe another version of the app still has it.
        return Ok(End::Retry("no_method".into(), format!("no @on_message has the topic {filter}")));
    };
    let declared = &method.declared;
    // The type may have changed since the message was stored.
    let data = match shape::fit(&declared.schema, data, "") {
        Ok(data) => data,
        Err(why) => return Ok(lost("E_VALIDATION", why)),
    };
    let mut arguments = Map::new();
    arguments.insert(declared.message.clone(), data);
    if let Some(parameter) = &declared.delivery {
        let delivery = json!({"id": id, "topic": topic, "again": flag("again"), "sent_id": flag("sent_id")});
        arguments.insert(parameter.clone(), delivery);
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
    let work = app.work.ok_or_else(|| Error::refused("unavailable", "this engine does not run marked methods"))?;
    match work.ask(call).await {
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
                app.jobs.put(tenant, input.to_vec(), app.settings.retries, RUN_AGAIN, None).await?;
                Ok(End::Done)
            }
            "E_VALIDATION" | "E_FORBIDDEN" | "E_NOT_FOUND" => Ok(lost(error.code(), error.message())),
            code => Ok(End::Retry(code.to_owned(), format!("{} could not be run", declared.name))),
        },
    }
}
