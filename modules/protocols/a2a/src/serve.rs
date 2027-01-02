//! The two doors: `POST /a2a` and the card. The engine has checked the token
//! before `a2a.http/1` runs; here the permission of the door, the version and the
//! JSON-RPC form are checked.

use std::sync::Arc;

use serde_json::{Value, json};
use v2_jsonrpc::{Id, Limits, METHOD_NOT_FOUND, Message, read, result};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::ops::{self, Caller};
use crate::state::{Ready, State};
use crate::stream;
use crate::wire::{BAD_VERSION, BUSY, Fault, NO_PUSH, VERSION, unsupported};
use crate::{params, settings::Config};

fn pair(name: &str, value: &str) -> Val {
    Val::list([Val::from(name), Val::from(value)])
}

/// An answer with a status and headers.
fn web(status: i64, headers: Vec<Val>, body: Option<Vec<u8>>) -> Reply {
    Reply::Value(Val::list([Val::Int(status), Val::list(headers), body.map_or(Val::Null, Val::from)]))
}

fn json_body(body: Vec<u8>) -> Reply {
    web(200, vec![pair("content-type", "application/json")], Some(body))
}

/// The answer of a request with an id.
pub(crate) fn answer(id: Id<'_>, value: Result<Value, Fault>) -> Vec<u8> {
    match value {
        Ok(value) => result(id, |out| out.extend_from_slice(value.to_string().as_bytes())),
        Err(fault) => fault.body(Some(id)),
    }
}

/// `[handle, tenant, user, permissions, limited]`, or None without a caller.
pub(crate) fn caller(args: &Args<'_>) -> Result<Option<Caller>, Error> {
    if args.is_null(4) {
        return Ok(None);
    }
    let cell = args.list(4)?;
    let permissions = cell.list(3)?;
    let permissions = (0..permissions.len()).map(|at| permissions.text(at).map(str::to_owned));
    let caller = Caller {
        handle: cell.int(0)?,
        tenant: cell.text(1)?.to_owned(),
        user: cell.text(2)?.to_owned(),
        permissions: permissions.collect::<Result<_, _>>()?,
        limited: cell.bool(4)?,
        cell: cell.to_val(),
    };
    Ok((!caller.tenant.is_empty() && !caller.user.is_empty()).then_some(caller))
}

/// The version of the request: the header, or the query parameter. Empty means
/// 0.3 (specification 3.6.2), which is not spoken.
pub(crate) fn speaks(header: Option<&str>, query: &str) -> bool {
    let asked = header.map(str::trim).filter(|value| !value.is_empty()).or_else(|| {
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs.into_iter().find(|(name, _)| name.eq_ignore_ascii_case("a2a-version")).map(|(_, value)| value)
    });
    asked.is_some_and(|asked| {
        asked.strip_prefix(VERSION).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// The one value of a header.
fn header<'a>(headers: &Args<'a>, name: &str) -> Result<Option<&'a str>, Error> {
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        if pair.text(0)? == name {
            return pair.text(1).map(Some);
        }
    }
    Ok(None)
}

/// What the gate lets through.
struct Request {
    caller: Caller,
    body: Vec<u8>,
    speaks: bool,
}

fn gate(config: &Config, args: &Args<'_>) -> Result<Result<Request, Reply>, Error> {
    let Some(caller) = caller(args)? else {
        return Ok(Err(web(401, vec![pair("www-authenticate", "Bearer")], None)));
    };
    if !caller.may(config.permission.as_deref()) {
        return Ok(Err(web(403, Vec::new(), None)));
    }
    let headers = args.list(3)?;
    let json = header(&headers, "content-type")?.is_some_and(|value| {
        value.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case("application/json")
    });
    if !json {
        return Ok(Err(web(415, Vec::new(), None)));
    }
    let speaks = speaks(header(&headers, "a2a-version")?, args.text(2)?);
    Ok(Ok(Request { caller, body: args.bytes(5)?.to_vec(), speaks }))
}

async fn dispatch(state: Arc<State>, request: Request) -> Reply {
    let Some(ready) = state.ready.get() else { return web(404, Vec::new(), None) };
    let message = match read(&request.body, &Limits::default()) {
        Ok(message) => message,
        Err(fault) => {
            let fault = Fault { code: fault.code(), reason: None, message: fault.message() };
            return json_body(fault.body(None));
        }
    };
    let Message { id, method, params } = message;
    // A notification asks for no answer, and every method here does.
    let Some(id) = id else { return web(202, Vec::new(), None) };
    if !request.speaks {
        return json_body(BAD_VERSION.body(Some(id)));
    }
    let raw = params.map_or("{}", |raw| raw.get());
    let caller = request.caller;
    let answered = match &*method {
        "SendStreamingMessage" => return stream::send(state.clone(), caller, id, raw).unwrap_or_else(|fault| {
            json_body(fault.body(Some(id)))
        }),
        "SubscribeToTask" => {
            return match stream::subscribe(state.clone(), caller, id, raw).await {
                Ok(reply) => reply,
                Err(fault) => json_body(fault.body(Some(id))),
            };
        }
        other => unary(&state, ready, &caller, other, raw).await,
    };
    json_body(answer(id, answered))
}

async fn unary(state: &State, ready: &Ready, caller: &Caller, method: &str, raw: &str) -> Result<Value, Fault> {
    let catalogue = &ready.catalogue;
    match method {
        "SendMessage" => {
            let sent = params::send(raw)?;
            state.config.takes(&sent)?;
            let place = state.running.answering(&caller.tenant, &caller.user, state.config.running);
            let _place = place.map_err(|_| BUSY)?;
            Ok(ops::send(state, catalogue, caller, sent).await?.json())
        }
        "GetTask" => {
            let id = params::task_id(raw)?;
            Ok(ops::owned(state, catalogue, caller, &id).await?.task(true))
        }
        "CancelTask" => ops::cancel(state, catalogue, caller, &params::task_id(raw)?).await,
        "ListTasks" => ops::list(state, catalogue, caller, params::listing(raw)?).await,
        "CreateTaskPushNotificationConfig"
        | "GetTaskPushNotificationConfig"
        | "ListTaskPushNotificationConfigs"
        | "DeleteTaskPushNotificationConfig" => Err(NO_PUSH),
        "GetExtendedAgentCard" => Err(unsupported("There is no extended agent card.")),
        _ => Err(Fault { code: METHOD_NOT_FOUND, reason: None, message: "Method not found." }),
    }
}

/// `a2a.http/1`: one POST to `/a2a`.
pub(crate) fn http(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let request = call.args().and_then(|args| gate(&state.config, &args));
    Box::pin(async move {
        Ok(match request? {
            Ok(request) => dispatch(state, request).await,
            Err(refused) => refused,
        })
    })
}

/// `a2a.card/1`: the agent card.
pub(crate) fn card(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    Ok(match state.ready.get() {
        Some(ready) => web(
            200,
            vec![pair("content-type", "application/json"), pair("cache-control", "public, max-age=300")],
            Some(ready.card.clone()),
        ),
        None => web(404, Vec::new(), Some(json!({"error": "no agent card"}).to_string().into_bytes())),
    })
}
