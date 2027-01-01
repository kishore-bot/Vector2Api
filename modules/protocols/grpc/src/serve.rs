//! `grpc.call/1`: one RPC. The arguments are those of a web route:
//! `[method, path, query, LIST of [name, value], asker, body]`.
//!
//! A refusal before the answer is a head with `grpc-status` and no body. An
//! answer of one message is complete, with its trailers. A stream is a flow of
//! framed messages and then the trailers; it never fails: a failure after the
//! head is a status in the trailers.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, timeout_at};
use v2_sdk::{Args, Call, Error, Flow, Level, Out, Reply, Val, Work};

use crate::state::{Ready, State};
use crate::wire::{self, GrpcStatus};
use crate::health;

struct Head<'a> {
    path: &'a str,
    /// The handle of the caller, for the engine. NULL without one. Never logged.
    handle: Val,
    body: &'a [u8],
    time: Result<Option<Duration>, GrpcStatus>,
}

fn read<'a>(args: Args<'a>) -> Result<Head<'a>, Error> {
    let list = args.list(3)?;
    let mut headers = Vec::with_capacity(list.len());
    for at in 0..list.len() {
        let pair = list.list(at)?;
        headers.push((pair.text(0)?, pair.text(1)?));
    }
    let handle = match args.is_null(4) {
        true => Val::Null,
        false => Val::Int(args.list(4)?.int(0)?),
    };
    let time = wire::request(args.text(0)?, args.text(2)?, &headers);
    Ok(Head { path: args.text(1)?, handle, body: args.bytes(5)?, time })
}

fn header(name: &str, value: &str) -> Val {
    Val::list([Val::from(name), Val::from(value)])
}

fn content_type() -> Val {
    header("content-type", "application/grpc")
}

/// A status in the head, and no message.
fn refused(status: GrpcStatus) -> Reply {
    let headers = Val::list([
        content_type(),
        header("grpc-status", status.code()),
        header("grpc-message", status.message()),
    ]);
    Reply::Value(Val::list([Val::Int(200), headers, Val::Null]))
}

async fn trailers(out: &mut Out, status: GrpcStatus) -> Result<(), Error> {
    let mut pairs = vec![header("grpc-status", status.code())];
    if status != GrpcStatus::Ok {
        pairs.push(header("grpc-message", status.message()));
    }
    out.send(Val::list(pairs)).await
}

/// The head of an answer with messages.
fn head() -> Vec<Val> {
    vec![Val::Int(200), Val::list([content_type()])]
}

/// One message and status 0.
fn one(message: Vec<u8>) -> Reply {
    // Complete, so it takes no place of `max_live`.
    let end = Val::list([header("grpc-status", GrpcStatus::Ok.code())]);
    Reply::Value(Val::list([Val::Int(200), Val::list([content_type()]), Val::from(message), end]))
}

/// A failed ask of the engine. The log gets its code, the client a class.
fn broken(state: &State, error: &Error) -> GrpcStatus {
    match error.code() {
        "E_FORBIDDEN" => GrpcStatus::PermissionDenied,
        "E_UNAVAILABLE" => GrpcStatus::Unavailable,
        code => {
            state.host.log(Level::Error, &format!("grpc: a route could not be run: {code}"));
            GrpcStatus::Internal
        }
    }
}

/// The status of an HTTP answer and its body, from `engine.call/1`.
async fn run(state: &State, route: i64, handle: Val, input: Vec<u8>) -> Result<Vec<u8>, GrpcStatus> {
    let args = Val::list([Val::Int(route), handle, Val::from(input)]);
    match state.call.ask(args).await {
        Ok(Reply::Value(Val::List(items))) => match <[Val; 2]>::try_from(items) {
            Ok([Val::Int(status), Val::Bytes(body)]) => match GrpcStatus::from_http(status) {
                GrpcStatus::Ok => Ok(body),
                status => Err(status),
            },
            _ => Err(GrpcStatus::Internal),
        },
        Ok(_) => Err(GrpcStatus::Internal),
        Err(error) => Err(broken(state, &error)),
    }
}

/// Refuses, before the message is read, a caller that the route would refuse.
async fn may_call(state: &State, route: i64, handle: Val) -> Result<(), GrpcStatus> {
    let args = Val::list([Val::Int(route), handle, Val::from(Vec::new())]);
    match state.may_call.ask(args).await {
        Ok(Reply::Nothing) => Ok(()),
        Ok(Reply::Value(Val::List(items))) => match items.first() {
            Some(&Val::Int(status)) => Err(GrpcStatus::from_http(status)),
            _ => Err(GrpcStatus::Internal),
        },
        Ok(_) => Err(GrpcStatus::Internal),
        Err(error) => Err(broken(state, &error)),
    }
}

/// Opens a stream route and waits for its status.
async fn open(state: &State, route: i64, handle: Val, input: Vec<u8>) -> Result<Flow, GrpcStatus> {
    let args = Val::list([Val::Int(route), handle, Val::from(input)]);
    let mut flow = state.open.open(args).await.map_err(|error| broken(state, &error))?;
    // The first block is the status alone, or a refusal with its body.
    let block = flow.next().await.map_err(|error| broken(state, &error))?;
    let status = block.as_ref().and_then(|block| block.items().int(0).ok());
    match status.map(GrpcStatus::from_http) {
        Some(GrpcStatus::Ok) => Ok(flow),
        Some(status) => Err(status),
        None => Err(GrpcStatus::Internal),
    }
}

/// Every item of the stream becomes one message, `max` at most.
async fn pump(
    ready: &Ready,
    response: usize,
    flow: &mut Flow,
    out: &mut Out,
    until: Option<Instant>,
    (max_message, max_messages): (usize, u64),
) -> Result<GrpcStatus, Error> {
    let mut sent = 0;
    loop {
        let block = match until {
            Some(until) => match timeout_at(until, flow.next()).await {
                Ok(block) => block,
                Err(_) => return Ok(GrpcStatus::DeadlineExceeded),
            },
            None => flow.next().await,
        };
        let block = match block {
            Ok(Some(block)) => block,
            Ok(None) => return Ok(GrpcStatus::Ok),
            Err(_) => return Ok(GrpcStatus::Internal),
        };
        for at in 0..block.len() {
            if sent >= max_messages {
                return Ok(GrpcStatus::ResourceExhausted);
            }
            let message = match block.items().bytes(at) {
                Ok(item) => ready.codec.encode(response, item, max_message),
                Err(_) => Err(GrpcStatus::Internal),
            };
            match message {
                Ok(message) => out.send(Val::from(message)).await?,
                Err(status) => return Ok(status),
            }
            sent += 1;
        }
    }
}

async fn serve(state: &State, ready: Arc<Ready>, request: Head<'_>, until: Option<Instant>) -> Result<Reply, GrpcStatus> {
    let max = state.config.max_message;
    if state.config.health && request.path == health::CHECK {
        let package = format!("{}.", state.config.package);
        let serves = |name: &str| {
            let service = name.strip_prefix(&package);
            service.is_some_and(|service| ready.codec.api().methods.iter().any(|one| one.service == service))
        };
        return health::check(request.body, max, serves).map(one);
    }
    let at = *ready.paths.get(request.path).ok_or(GrpcStatus::Unimplemented)?;
    let method = ready.codec.api().methods[at].clone();
    // Dropping a future cancels the ask, and with it the route.
    let late = |_| GrpcStatus::DeadlineExceeded;
    if !method.public {
        let asked = may_call(state, method.route, request.handle.clone());
        match until {
            Some(until) => timeout_at(until, asked).await.map_err(late)??,
            None => asked.await?,
        }
    }
    let input = ready.codec.decode(method.request, request.body, max)?;
    if !method.stream {
        let work = run(state, method.route, request.handle, input);
        let body = match until {
            Some(until) => timeout_at(until, work).await.map_err(late)??,
            None => work.await?,
        };
        return ready.codec.encode(method.response, &body, max).map(one);
    }
    let work = open(state, method.route, request.handle, input);
    let mut flow = match until {
        Some(until) => timeout_at(until, work).await.map_err(late)??,
        None => work.await?,
    };
    let limits = (max, state.config.max_messages);
    Ok(Reply::with_flow(head(), move |mut out| {
        Box::pin(async move {
            let status = pump(&ready, method.response, &mut flow, &mut out, until, limits).await?;
            trailers(&mut out, status).await?;
            Ok(Reply::Nothing)
        })
    }))
}

/// `grpc.call/1`.
pub(crate) fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let request = read(call.args()?)?;
        let time = match request.time {
            Ok(time) => time,
            Err(status) => return Ok(refused(status)),
        };
        let until = time.and_then(|time| Instant::now().checked_add(time));
        let Some(Ok(ready)) = state.ready.get() else {
            return Ok(refused(GrpcStatus::Unavailable));
        };
        Ok(serve(state, ready.clone(), request, until).await.unwrap_or_else(refused))
    })
}
