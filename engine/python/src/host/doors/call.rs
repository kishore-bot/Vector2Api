//! `engine.call/1`: runs a route of the app for a module, as a request from outside
//! would run. Arguments: `[number INT, handle INT or NULL, body BYTES]`. The answer
//! is `[status INT, body BYTES]`, also for a refusal of the checks.

use std::future::Future;
use std::sync::Arc;

use bytes::Bytes;
use v2_abi::{Answer, Cell, FAILED, OK, REFUSED, Value};
use v2_core::limits::Permit;
use v2_core::{Error, Response};
use v2_loader::{Completer, Owned, Switch, cell_answer, failure};
use v2_runtime::{Reply, Service};

use super::Engine;

/// The arguments of a call, read and copied: the cells end when the call returns.
struct Ask {
    number: i64,
    handle: Option<u64>,
    body: Vec<u8>,
}

fn parse(args: &Cell<'_>) -> Result<Ask, &'static str> {
    let Value::List(items) = args.get() else {
        return Err("engine.call takes a list: [number, handle, body]");
    };
    let [number, handle, body] = items else {
        return Err("engine.call takes three values: [number, handle, body]");
    };
    let Value::Int(number) = number.get() else {
        return Err("the number of the route must be an INT");
    };
    let handle = match handle.get() {
        Value::Null => None,
        Value::Int(handle) => Some(u64::try_from(handle).map_err(|_| "the handle must not be negative")?),
        _ => return Err("the handle must be an INT, or NULL for a public route"),
    };
    let Value::Bytes(body) = body.get() else {
        return Err("the body must be BYTES");
    };
    Ok(Ask { number, handle, body: body.to_vec() })
}

/// The answer for a response of the app: `[status, body]`.
fn answer_of(response: Response) -> Answer {
    let status = i64::from(response.status.as_u16());
    cell_answer(OK, Owned::List(vec![Owned::Int(status), Owned::Bytes(response.body)]))
}

/// The permits that a call holds until its answer.
type Held = ([Option<Permit>; 2], Permit);

impl Engine {
    pub(super) fn call(&self, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        let ask = match parse(args) {
            Ok(ask) => ask,
            Err(message) => return done.answer(failure(FAILED, "args", message)),
        };
        let Some(app) = self.app() else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        // The caller of the request that asks, from its handle. Never from the module's own words.
        let caller = match ask.handle {
            None => None,
            Some(handle) => {
                let found = v2_loader::handle_holder(handle).and_then(|holder| self.caller(holder.caller));
                match found {
                    Some(caller) => Some(caller),
                    None => return done.answer(failure(REFUSED, "E_FORBIDDEN", "the request that asks has ended")),
                }
            }
        };
        let Ok(index) = usize::try_from(ask.number) else {
            return done.answer(failure(REFUSED, "E_NOT_FOUND", "no route has this number"));
        };
        let Some(inner) = self.inner.enter() else {
            return done.answer(answer_of(Response::from(Error::Busy)));
        };
        let mut call = match app.admit_inner(index, caller) {
            Ok(call) => call,
            Err(response) => return done.answer(answer_of(response)),
        };
        // The places of the route stay with the call until its answer, as for a request.
        let held: Held = (std::mem::take(&mut call.permits), inner);
        match app.run(call, Bytes::from(ask.body)) {
            Reply::Now(response) => {
                drop(held);
                done.answer(answer_of(response));
            }
            Reply::Later(work) => self.drive(work, held, done, switch),
        }
    }

    /// Runs the work of a route that waits, on the network runtime. Cancelling the
    /// call aborts the task; the completer then answers `CANCELLED`.
    fn drive(
        &self,
        work: impl Future<Output = Response> + Send + 'static,
        held: Held,
        done: Completer,
        switch: &Arc<Switch>,
    ) {
        let Some(runtime) = self.runtime() else {
            drop(held);
            return done.answer(failure(FAILED, "unavailable", "the network is not running"));
        };
        let task = runtime.spawn(async move {
            let response = work.await;
            drop(held);
            done.answer(answer_of(response));
        });
        switch.arm(move || task.abort());
    }
}
