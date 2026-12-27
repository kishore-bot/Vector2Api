//! The services of the engine: the route, and the two steps of the start.

use tokio::sync::oneshot;
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::call::{self, Rules};
use crate::core::{Core, Shared};
use crate::errors::{invalid, odd};
use crate::flow;
use crate::request::Request;
use crate::work::{self, Engine};

fn answer(reply: flow::Reply) -> Reply {
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let mut headers = vec![header("cache-control", "no-store"), header("content-type", "application/json")];
    headers.extend(reply.headers.iter().map(|(name, value)| header(name, value)));
    Reply::Value(Val::list([Val::Int(reply.status), Val::list(headers), Val::Bytes(reply.body)]))
}

async fn handle(core: &Core, request: Request) -> flow::Reply {
    let (Some(methods), Some(net)) = (core.methods.get(), core.net.as_ref()) else {
        return flow::Reply::error(404, "E_NOT_FOUND", "there is no paid call");
    };
    let Some(method) = methods.get(&request.call) else {
        return flow::Reply::error(404, "E_NOT_FOUND", "there is no paid call of this name");
    };
    if let Err(refusal) = call::allowed(method, &request) {
        return refusal;
    }
    let runner = Engine {
        work: core.work,
        number: method.number,
        caller: request.caller.as_ref(),
        seconds: core.settings.work_seconds,
    };
    let rules = Rules { settings: &core.settings, mandates: core.mandates.as_ref() };
    let log = |message: &str| core.warn(message);
    call::pay(&rules, &core.store, net, &runner, method, &request, &log).await
}

/// `payments.http/1`. The call runs as a task of its own: a client that leaves
/// must not stop it between the payment and its record.
pub(crate) fn http(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let request = call.args().and_then(Request::read);
    let (send, receive) = oneshot::channel();
    // The outer error is a request that cannot be read, the inner one a full house.
    let started = request.map(|request| {
        call.background(async move {
            // A stop of the app waits for the payment to be recorded.
            let _hold = v2_sdk::hold();
            drop(send.send(handle(&core, request).await));
        })
    });
    Box::pin(async move {
        match started? {
            Ok(()) => receive.await.map(answer).map_err(|_| Error::failed("internal", "payments: the call was lost")),
            Err(_) => Ok(answer(flow::Reply::error(503, "E_UNAVAILABLE", "too many paid calls at once"))),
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

/// `payments.ready/1`: every `@paid` method and its price are checked, so a
/// mistake stops the start and not a paid call.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        let asked = Val::list([Val::from("payments")]);
        let Reply::Value(found) = core.works.ask(asked).await? else { return Err(odd("engine.works/1")) };
        let methods = work::methods(&found, core.settings.decimals)?;
        if methods.is_empty() {
            return Ok(Reply::Nothing);
        }
        if !core.settings.on() {
            return Err(invalid("set [payments] network, asset, pay_to and facilitator: the app has @paid methods"));
        }
        core.store.load().await?;
        core.methods.set(methods).map_err(|_| Error::failed("internal", "payments: started twice"))?;
        Ok(Reply::Nothing)
    })
}
