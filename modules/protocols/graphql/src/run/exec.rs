//! Runs the routes of the root fields through `engine.call/1`, with the handle of
//! the caller. Reads run side by side, and equal reads once. Mutations run one
//! after the other, each of them, also two equal ones.

use std::sync::Arc;

use futures_util::StreamExt;
use futures_util::stream;
use tokio::time::{Instant, timeout_at};
use v2_sdk::{Error, Level, Reply, Val};

use super::problem::{Problem, of_route};
use crate::lang::OperationKind;
use crate::plan::{Node, Plan};
use crate::state::{Ready, State};

/// The JSON of a route, or why there is none.
pub(super) type Outcome = Result<Arc<[u8]>, Problem>;

/// One route with its input.
#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) struct Wanted<'a> {
    pub route: i64,
    pub input: &'a str,
}

fn wanted<'a>(ready: &Ready, node: &'a Node) -> Option<Wanted<'a>> {
    let operation = node.operation.filter(|_| node.live)?;
    Some(Wanted { route: ready.schema.operations[operation].route, input: &node.args })
}

async fn call(state: &State, handle: Val, wanted: Wanted<'_>, until: Instant) -> Outcome {
    let late = || Problem::new("E_DEADLINE", "the answer took too long");
    if Instant::now() >= until {
        return Err(late());
    }
    let input = Val::from(wanted.input.as_bytes().to_vec());
    let args = Val::list([Val::Int(wanted.route), handle, input]);
    // Dropping the future cancels the ask, and with it the route.
    let asked = timeout_at(until, state.call.ask(args)).await.map_err(|_| late())?;
    match asked {
        Ok(Reply::Value(Val::List(items))) => match <[Val; 2]>::try_from(items) {
            Ok([Val::Int(status @ 200..=299), Val::Bytes(body)]) => match body.len() > state.config.max_answer {
                false => Ok(body.into()),
                true => Err(Problem::new("E_TOO_LARGE", &format!("the answer of status {status} is too large"))),
            },
            Ok([Val::Int(status), Val::Bytes(body)]) => Err(of_route(status, &body)),
            _ => Err(Problem::internal()),
        },
        Ok(_) => Err(Problem::internal()),
        Err(error) => Err(not_run(state, &error)),
    }
}

/// What a client hears when the engine did not run a route.
pub(crate) fn not_run(state: &State, error: &Error) -> Problem {
    match error.code() {
        "E_FORBIDDEN" => Problem::new("E_FORBIDDEN", "not permitted"),
        "E_UNAVAILABLE" => Problem::new("E_OVERLOAD", "the server is busy, try again"),
        code => {
            state.host.log(Level::Error, &format!("graphql: a route could not be run: {code}"));
            Problem::internal()
        }
    }
}

/// The calls of a query, each once, and for every root field the place of its
/// call. Equal means the same route with the same input; the caller is the same
/// for one document.
pub(super) fn once<'a>(ready: &Ready, roots: &'a [Node]) -> (Vec<Wanted<'a>>, Vec<Option<usize>>) {
    let mut unique: Vec<Wanted<'a>> = Vec::new();
    let places = roots
        .iter()
        .map(|node| {
            let one = wanted(ready, node)?;
            Some(unique.iter().position(|other| *other == one).unwrap_or_else(|| {
                unique.push(one);
                unique.len() - 1
            }))
        })
        .collect();
    (unique, places)
}

/// One outcome for each root field, in their order. None for a field that runs
/// no route.
pub(super) async fn run(state: &State, ready: &Ready, handle: &Val, plan: &Plan, until: Instant) -> Vec<Option<Outcome>> {
    if plan.kind == OperationKind::Mutation {
        let mut outcomes = Vec::with_capacity(plan.roots.len());
        for node in &plan.roots {
            outcomes.push(match wanted(ready, node) {
                Some(one) => Some(call(state, handle.clone(), one, until).await),
                None => None,
            });
        }
        return outcomes;
    }
    let (unique, places) = once(ready, &plan.roots);
    let calls: Vec<_> = unique.iter().map(|&one| call(state, handle.clone(), one, until)).collect();
    let done: Vec<Outcome> = stream::iter(calls).buffered(state.config.parallel).collect().await;
    places.into_iter().map(|place| place.map(|at| done[at].clone())).collect()
}
