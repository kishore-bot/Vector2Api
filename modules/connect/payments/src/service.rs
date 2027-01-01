//! The services of the engine: the two steps around a paid handler, and the two
//! steps of the start.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::call::{self, Rules};
use crate::core::{Core, Shared};
use crate::errors::{invalid, odd};
use crate::flow;
use crate::request::Request;
use crate::retention;
use crate::stuck;
use crate::tickets::{First, Gate};
use crate::work::{self, Method};

fn header(name: &str, value: &str) -> Val {
    Val::list([Val::from(name), Val::from(value)])
}

/// `[status, headers, body]`: an answer of the module.
fn answer(reply: flow::Reply) -> Reply {
    let mut headers = vec![header("cache-control", "no-store"), header("content-type", "application/json")];
    headers.extend(reply.headers.iter().map(|(name, value)| header(name, value)));
    Reply::Value(Val::list([Val::Int(reply.status), Val::list(headers), Val::Bytes(reply.body)]))
}

/// `[headers]`: the answer of the handler stays, with the receipt.
fn added(reply: &flow::Reply) -> Reply {
    let mut headers = vec![header("cache-control", "no-store")];
    headers.extend(reply.headers.iter().map(|(name, value)| header(name, value)));
    Reply::Value(Val::list([Val::list(headers)]))
}

async fn pay(core: &Core, gate: &Gate, request: &Request, method: &Method) -> flow::Reply {
    let Some(net) = core.net.as_ref() else {
        return flow::Reply::error(503, "E_UNAVAILABLE", "paid calls are not set up");
    };
    if let Err(refusal) = call::allowed(method, request) {
        return refusal;
    }
    let rules = Rules { settings: &core.settings, mandates: core.mandates.as_ref() };
    let log = |message: &str| core.warn(message);
    call::pay(&rules, &core.store, net, gate, method, request, &log).await
}

/// `payments.before/1`. The payment runs as a task of its own, which lives until
/// the handler has ended and the money is settled.
pub(crate) fn before(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let request = call.args().and_then(|args| Request::read(args, core.settings.decimals));
    let (first, started) = oneshot::channel();
    let (last, ended) = oneshot::channel();
    // The outer error is a request that cannot be read, the inner one a full house.
    let running = request.map(|(request, method)| {
        call.background(async move {
            // A stop of the app waits for the payment to be recorded.
            let _hold = v2_sdk::hold();
            let gate = Gate {
                tickets: Arc::clone(&core.tickets),
                first: Mutex::new(Some(first)),
                last: Mutex::new(Some(ended)),
                limit: Duration::from_secs(core.settings.work_seconds.unsigned_abs()),
            };
            let reply = pay(&core, &gate, &request, &method).await;
            match gate.first.into_inner().ok().flatten() {
                // The handler never ran: this is the whole answer.
                Some(first) => drop(first.send(First::Answer(reply))),
                None => drop(last.send(reply)),
            }
        })
    });
    Box::pin(async move {
        match running? {
            Ok(()) => match started.await {
                Ok(First::Run(ticket)) => Ok(Reply::Value(Val::Int(ticket))),
                Ok(First::Answer(reply)) => Ok(answer(reply)),
                Err(_) => Err(Error::failed("internal", "payments: the call was lost")),
            },
            Err(_) => Ok(answer(flow::Reply::error(503, "E_UNAVAILABLE", "too many paid calls at once"))),
        }
    })
}

/// `payments.after/1`: `[ticket, status, body or NULL]`.
pub(crate) fn after(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let read = call.args().and_then(|args| {
        let body = if args.is_null(2) { Vec::new() } else { args.bytes(2)?.to_vec() };
        Ok((args.int(0)?, args.int(1)?, body))
    });
    Box::pin(async move {
        let (ticket, status, body) = read?;
        let lost = || Error::failed("internal", "payments: the call took too long, or its ticket is unknown");
        let waiting = core.tickets.take(ticket).ok_or_else(lost)?;
        let same = body.clone();
        waiting.ended.send((status, body)).map_err(|_| lost())?;
        let reply = waiting.last.await.map_err(|_| lost())?;
        if reply.status == status && reply.body == same {
            Ok(added(&reply))
        } else {
            Ok(answer(reply))
        }
    })
}

/// `payments.load/1`: the table reaches the database module, also before `migrate`.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        if core.settings.on() {
            core.store.load().await?;
        }
        Ok(Reply::Nothing)
    })
}

/// `payments.ready/1`: the price of every `@paid` route is checked, so a mistake
/// stops the start and not a paid call.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let started = if core.settings.on() && core.settings.keep_days.is_some() {
        let (core, host) = (core.clone(), call.host().clone());
        call.background(async move { retention::serve(core, host.stopping()).await })
    } else {
        Ok(())
    };
    Box::pin(async move {
        started?;
        let asked = Val::list([Val::from("payments")]);
        let Reply::Value(found) = core.works.ask(asked).await? else { return Err(odd("engine.works/1")) };
        if work::methods(&found, core.settings.decimals)?.is_empty() {
            return Ok(Reply::Nothing);
        }
        if !core.settings.on() {
            return Err(invalid("set [payments] network, asset, pay_to and facilitator: the app has @paid routes"));
        }
        core.store.load().await?;
        let (watched, host) = (core.clone(), call.host().clone());
        call.background(async move { stuck::serve(watched, host.stopping()).await })?;
        Ok(Reply::Nothing)
    })
}
