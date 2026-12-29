//! The module route gets identity and permissions from the engine, before it reads the change.

use std::sync::Arc;

use serde::Deserialize;
use v2_sdk::{Args, Call, Error, Level, Val, Work};

use crate::{State, invalid, unavailable};
use crate::settings::valid_name;
use crate::store::Change;

#[derive(Deserialize)]
#[serde(untagged)]
enum Value {
    On(bool),
    Percent(u8),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
    /// Omit user to apply an override to the caller's whole tenant.
    user: Option<String>,
    /// Omit value to remove the override.
    value: Option<Value>,
}

struct Request {
    tenant: String,
    actor: String,
    input: Input,
}

fn person(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
}

fn allowed(args: &Args<'_>) -> Result<Request, Error> {
    let denied = || Error::refused("E_FORBIDDEN", "feature flag changes need flags:manage in a verified tenant");
    let asker = args.list(4).map_err(|_| denied())?;
    let tenant = asker.text(1)?;
    let actor = asker.text(2)?;
    let permissions = asker.list(3)?;
    if !person(tenant) || !person(actor) || !(0..permissions.len()).any(|i| permissions.text(i) == Ok("flags:manage")) {
        return Err(denied());
    }
    let body = args.bytes(5)?;
    if body.len() > 2048 {
        return Err(invalid("a feature flag change is at most 2048 bytes"));
    }
    let input: Input = serde_json::from_slice(body)
        .map_err(|_| invalid("send a flag name, optional user, and true, false, percent, or null value"))?;
    if input.user.as_deref().is_some_and(|user| !person(user))
        || matches!(input.value, Some(Value::Percent(n)) if n > 100)
    {
        return Err(invalid("use a user id of 1 to 256 bytes and a whole percent from 0 to 100"));
    }
    Ok(Request { tenant: tenant.into(), actor: actor.into(), input })
}

pub(crate) fn manage(call: Call<Arc<State>>) -> Work {
    let request = call.args().and_then(|args| allowed(&args));
    Box::pin(async move {
        let Request { tenant, actor, input } = request?;
        let state = call.instance();
        let defaults = state.defaults.get().ok_or_else(unavailable)?;
        // A flag that the code no longer has can still be cleared.
        if input.value.is_some() && !defaults.contains_key(&input.name) || !valid_name(&input.name) {
            return Err(invalid("declare the flag before changing its override"));
        }
        let value = input.value.map(|value| match value {
            Value::On(on) => u8::from(on) * 100,
            Value::Percent(n) => n,
        });
        let change = Change {
            tenant: &tenant, actor: &actor, user: input.user.as_deref().unwrap_or_default(),
            name: &input.name, value,
        };
        state.store.change(change).await.map_err(|error| {
            if error.code() == "E_VALIDATION" {
                return error;
            }
            state.host.log(Level::Warn, "flags: the database did not confirm a flag change");
            unavailable()
        })?;
        Ok(Val::list([
            Val::Int(204),
            Val::list([Val::list([Val::from("cache-control"), Val::from("no-store")])]),
            Val::Null,
        ]).into())
    })
}
