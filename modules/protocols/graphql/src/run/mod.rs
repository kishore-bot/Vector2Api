//! `graphql.http/1`: one request. The arguments are those of a web route:
//! `[method, path, query, LIST of [name, value], asker, body]`, and the answer is
//! `[status, LIST of [name, value], body]`.
//!
//! The order is fixed: read the request, check the whole document and its limits,
//! run the routes, cut the answers down to the fields that were asked for.

pub(crate) mod cache;
mod exec;
mod introspect;
pub(crate) mod project;
pub(crate) mod request;
#[cfg(test)]
mod tests;
pub(crate) mod problem;

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use self::problem::Refused;
use crate::lang::{OperationKind, Refusal};
use crate::plan::{self, Plan};
use crate::state::{Ready, State};

pub(crate) struct Incoming<'a> {
    pub method: &'a str,
    pub query: &'a str,
    pub content_type: Option<&'a str>,
    /// The handle of the caller, for the engine. NULL without one. Never logged.
    handle: Val,
    pub body: &'a [u8],
}

fn read<'a>(args: Args<'a>) -> Result<Incoming<'a>, Error> {
    let headers = args.list(3)?;
    let mut content_type = None;
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        if pair.text(0)? == "content-type" {
            // Sent twice is not one type.
            content_type = match content_type {
                None => Some(pair.text(1)?),
                Some(_) => Some(""),
            };
        }
    }
    let handle = match args.is_null(4) {
        true => Val::Null,
        false => Val::Int(args.list(4)?.int(0)?),
    };
    Ok(Incoming { method: args.text(0)?, query: args.text(2)?, content_type, handle, body: args.bytes(5)? })
}

fn answer(status: u16, body: Vec<u8>) -> Reply {
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let mut headers = vec![header("content-type", "application/json")];
    if status == 405 {
        headers.push(header("allow", "POST"));
    }
    Reply::Value(Val::list([Val::Int(i64::from(status)), Val::list(headers), Val::from(body)]))
}

pub(crate) fn unfit(refusal: Refusal) -> Refused {
    match refusal {
        Refusal::Invalid(message) => Refused::new(422, "E_VALIDATION", message),
        other => other.into(),
    }
}

/// A GET only reads: a browser sends one from any website, with its cookies.
fn allowed_over_get(ready: &Ready, plan: &Plan) -> Result<(), Refused> {
    let writes = plan.roots.iter().filter(|node| node.live).filter_map(|node| node.operation);
    let only_gets = writes.into_iter().all(|at| ready.schema.operations[at].get);
    match plan.kind == OperationKind::Query && only_gets {
        true => Ok(()),
        false => Err(Refused::new(405, "E_METHOD", "send this operation with POST")),
    }
}

pub(crate) use exec::not_run;

/// Refuses a caller without a login before its document is read, when no field
/// is public. The engine decides, with the words that a field would give.
pub(crate) async fn login(state: &State, ready: &Ready, handle: &Val) -> Result<(), Refused> {
    let Some(route) = ready.schema.login_route().filter(|_| matches!(handle, Val::Null)) else {
        return Ok(());
    };
    let args = Val::list([Val::Int(route), Val::Null, Val::from(Vec::new())]);
    if let Ok(Reply::Value(Val::List(items))) = state.may_call.ask(args).await
        && let Ok([Val::Int(401), Val::Bytes(body)]) = <[Val; 2]>::try_from(items)
    {
        // Any other answer leaves it to the fields, which each ask the engine again.
        return Err(Refused::new(401, "E_UNAUTHORIZED", problem::of_route(401, &body).message));
    }
    Ok(())
}

/// Runs a query or a mutation that is planned, and cuts its answer. The same for
/// HTTP and for a socket.
pub(crate) async fn execute(
    state: &State,
    ready: &Ready,
    handle: &Val,
    plan: &Plan,
    until: Instant,
) -> Result<Vec<u8>, Refused> {
    let outcomes = exec::run(state, ready, handle, plan, until).await;
    project::answer(&ready.schema, &state.config, plan, &outcomes)
}

async fn serve(state: &State, ready: Arc<Ready>, incoming: Incoming<'_>) -> Result<Vec<u8>, Refused> {
    let until = Instant::now() + Duration::from_secs(state.config.time_limit);
    login(state, &ready, &incoming.handle).await?;
    let asked = request::read(&incoming, &ready.known, &state.config, &state.cache)?;
    let name = asked.operation_name.as_deref();
    // A document that was read but does not fit the schema is a 422.
    let plan = plan::plan(&ready.schema, &state.config, &asked.document, name, &asked.variables).map_err(unfit)?;
    if plan.kind == OperationKind::Subscription {
        let why = format!("a subscription needs a WebSocket at {}", crate::ws::PATH);
        return Err(Refused::new(400, "E_VALIDATION", why));
    }
    // HEAD is answered by the GET route, so everything but POST is a read.
    if incoming.method != "POST" {
        allowed_over_get(&ready, &plan)?;
    }
    execute(state, &ready, &incoming.handle, &plan, until).await
}

/// `graphql.http/1`.
pub(crate) fn http(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let incoming = read(call.args()?)?;
        let served = match state.ready.get() {
            Some(Ok(ready)) => serve(state, ready.clone(), incoming).await,
            _ => Err(Refused::new(503, "E_OVERLOAD", "GraphQL is not ready")),
        };
        Ok(match served {
            Ok(body) => answer(200, body),
            Err(refused) => answer(refused.status, refused.body()),
        })
    })
}
