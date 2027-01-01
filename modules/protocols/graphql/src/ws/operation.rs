//! One `subscribe` message: the same reading, checks and limits as a request over
//! HTTP. A query or a mutation runs as there. A subscription runs its stream
//! route through `engine.open/1`, and each item becomes one `next`.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, timeout_at};
use v2_sdk::{Flow, Val};

use super::message;
use super::{Link, Unsent};
use crate::lang::OperationKind;
use crate::plan::{self, Plan};
use crate::run::problem::{Problem, Refused, of_route};
use crate::run::request::{self, Members};
use crate::run::{self, project};

/// The items that are read ahead of the client.
const AHEAD: usize = 8;

/// What is left to say when an operation ends.
pub(super) enum Last {
    /// The one result of a query or a mutation.
    Result(Vec<u8>),
    Complete,
    /// A list of errors.
    Error(String),
    /// The socket is over.
    Gone,
}

pub(super) struct Done {
    pub id: String,
    pub seq: u64,
    pub last: Last,
}

fn refused(code: &'static str, message: impl Into<String>) -> String {
    Refused::new(200, code, message).errors()
}

pub(super) fn full(most: usize) -> String {
    let why = format!("{most} operations run on this socket already. Complete one, or raise [graphql] max_subscriptions");
    refused("E_RATE_LIMIT", why)
}

pub(super) fn too_large_to_send() -> String {
    refused("E_TOO_LARGE", "the answer is larger than [limits] session_send_bytes")
}

pub(super) async fn run(link: &Link<'_>, id: String, seq: u64, payload: Members) -> Done {
    let last = match perform(link, &id, &payload).await {
        Ok(last) => last,
        Err(refused) => Last::Error(refused.errors()),
    };
    Done { id, seq, last }
}

async fn perform(link: &Link<'_>, id: &str, payload: &Members) -> Result<Last, Refused> {
    let (state, ready) = (link.state, link.ready);
    let until = Instant::now() + Duration::from_secs(state.config.time_limit);
    run::login(state, ready, &link.handle).await?;
    let asked = request::of_members(payload, &ready.known, &state.config, &state.cache)?;
    let name = asked.operation_name.as_deref();
    let plan = plan::plan(&ready.schema, &state.config, &asked.document, name, &asked.variables).map_err(run::unfit)?;
    if plan.kind != OperationKind::Subscription {
        return run::execute(state, ready, &link.handle, &plan, until).await.map(Last::Result);
    }
    Ok(subscribe(link, id, &plan, until).await)
}

/// `time_limit` holds for the opening; `max_subscription_time` for the stream.
async fn subscribe(link: &Link<'_>, id: &str, plan: &Plan, until: Instant) -> Last {
    let config = &link.state.config;
    let Some((node, operation)) = plan.roots.first().and_then(|node| Some((node, node.operation?))) else {
        return Last::Error(Problem::internal().errors(""));
    };
    let route = link.ready.schema.operations[operation].route;
    let input = Val::from(node.args.as_bytes().to_vec());
    let args = Val::list([Val::Int(route), link.handle.clone(), input]);
    let flow = match timeout_at(until, open(link, args)).await {
        Ok(Ok(flow)) => flow,
        Ok(Err(problem)) => return Last::Error(problem.errors(&node.key)),
        Err(_) => return Last::Error(Problem::new("E_DEADLINE", "the answer took too long").errors(&node.key)),
    };
    let end = Instant::now() + Duration::from_secs(config.max_subscription_time);
    // Whatever wins, the flow is dropped here, which ends the handler.
    timeout_at(end, pump(link, id, plan, &node.key, flow)).await.unwrap_or_else(|_| {
        let why = "the subscription reached [graphql] max_subscription_time. Subscribe again";
        Last::Error(Problem::new("E_DEADLINE", why).errors(&node.key))
    })
}

/// Opens the stream route and waits for its status.
async fn open(link: &Link<'_>, args: Val) -> Result<Flow, Problem> {
    let not_run = |error| run::not_run(link.state, &error);
    let mut flow = link.state.open.open(args).await.map_err(not_run)?.max(AHEAD);
    // The first block is the status alone, or a refusal with its body.
    let block = flow.next().await.map_err(not_run)?.ok_or_else(Problem::internal)?;
    let items = block.items();
    match items.int(0) {
        Ok(200..=299) => Ok(flow),
        Ok(status) => Err(of_route(status, items.bytes(1).unwrap_or_default())),
        Err(_) => Err(Problem::internal()),
    }
}

/// Every item of the stream becomes one `next`, cut to the fields asked for. The
/// stream is asked again only when the client has room.
async fn pump(link: &Link<'_>, id: &str, plan: &Plan, key: &str, mut flow: Flow) -> Last {
    let config = &link.state.config;
    let failed = |code: &str, why: &str| Last::Error(Problem::new(code, why).errors(key));
    loop {
        let block = match flow.next().await {
            Ok(Some(block)) => block,
            Ok(None) => return Last::Complete,
            Err(_) => return failed("E_INTERNAL", "the stream broke off"),
        };
        for at in 0..block.len() {
            let Ok(item) = block.items().bytes(at) else { return failed("E_INTERNAL", "internal error") };
            if item.len() > config.max_answer {
                return failed("E_TOO_LARGE", "an item of the stream is too large");
            }
            let outcome = [Some(Ok(Arc::from(item)))];
            let body = match project::answer(&link.ready.schema, config, plan, &outcome) {
                Ok(body) => body,
                Err(refused) => return Last::Error(refused.errors()),
            };
            match link.send(message::next(id, &body)).await {
                Ok(()) => {}
                Err(Unsent::TooLarge) => return Last::Error(too_large_to_send()),
                Err(Unsent::Gone) => return Last::Gone,
            }
        }
    }
}
