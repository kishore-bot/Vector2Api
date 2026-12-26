//! `engine.call/1`: runs a route of the app for a module, as a request from outside
//! would run. Arguments: `[number INT, handle INT or NULL, input BYTES]`, where
//! `input` is one JSON object by the names of the handler's parameters. The answer
//! is `[status INT, body BYTES]`, also for a refusal of the checks.

use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use http::StatusCode;
use v2_abi::{Answer, Cell, FAILED, OK, REFUSED, Value};
use v2_core::error::error_response;
use v2_core::limits::Permit;
use v2_core::{Error, Response};
use v2_loader::{Completer, Holder, Owned, Switch, attach_handle, cell_answer, failure, handle_holder};
use v2_runtime::{App as Routes, InnerParts, Reply, Service};
use v2_schema::split_input;

use super::{Engine, read};

/// The most module calls that lead to one another.
const MAX_DEPTH: u8 = 8;

/// The arguments of a call, read and copied: the cells end when the call returns.
struct Ask {
    number: i64,
    handle: Option<u64>,
    input: Vec<u8>,
}

fn parse(args: &Cell<'_>) -> Result<Ask, &'static str> {
    let Value::List(items) = args.get() else {
        return Err("engine.call takes a list: [number, handle, input]");
    };
    let [number, handle, input] = items else {
        return Err("engine.call takes three values: [number, handle, input]");
    };
    let Value::Int(number) = number.get() else {
        return Err("the number of the route must be an INT");
    };
    // A handle is a bit pattern of the engine, so any INT may be one.
    let handle = match handle.get() {
        Value::Null => None,
        Value::Int(handle) => Some(handle as u64),
        _ => return Err("the handle must be an INT, or NULL for a public route"),
    };
    let Value::Bytes(input) = input.get() else {
        return Err("the input must be BYTES: one JSON object");
    };
    Ok(Ask { number, handle, input: input.to_vec() })
}

/// The answer for a response of the app: `[status, body]`, in the error form of the app.
fn answer_of(app: &Routes, response: Response) -> Answer {
    let response = if response.status.is_client_error() || response.status.is_server_error() {
        app.format_error(response)
    } else {
        response
    };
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
        let (Some(app), Some(runtime)) = (self.app(), self.runtime()) else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let ended = || failure(REFUSED, "E_FORBIDDEN", "the request that asks has ended");
        // The request that asks, from its handle. Never from the module's own words.
        let holder: Option<Holder> = match ask.handle {
            None => None,
            Some(handle) => match handle_holder(handle) {
                Some(holder) => Some(holder),
                None => return done.answer(ended()),
            },
        };
        let caller = match &holder {
            None => None,
            Some(holder) => match self.caller(holder.caller) {
                Some(caller) => Some(caller),
                None => return done.answer(ended()),
            },
        };
        let infos = read(&self.infos).clone();
        // Only the listed routes: the web paths of modules come after them.
        let found = usize::try_from(ask.number).ok().and_then(|index| Some((index, infos.get(index)?)));
        let Some((index, info)) = found else {
            return done.answer(failure(REFUSED, "E_NOT_FOUND", "no route has this number"));
        };
        let depth = holder.as_ref().map_or(0, |holder| holder.depth);
        if depth >= MAX_DEPTH {
            let message = "8 module calls already lead to this one. A route calls itself through a module.";
            let refused = error_response(StatusCode::BAD_REQUEST, "E_VALIDATION", message, &[]);
            return done.answer(answer_of(&app, refused));
        }
        // The end of the request that asks. A stream has none, so its calls get their own.
        let until = holder
            .as_ref()
            .and_then(|holder| holder.until)
            .unwrap_or_else(|| Instant::now() + self.deadline());
        let Some(inner) = self.inner.enter() else {
            return done.answer(answer_of(&app, Response::from(Error::Busy)));
        };
        if let Some(handle) = ask.handle
            && !attach_handle(handle, switch)
        {
            return done.answer(ended());
        }
        let parts = || {
            let parts = split_input(&ask.input, &info.params)?;
            Ok(InnerParts { path: parts.path, query: parts.query, body: parts.body })
        };
        let (mut call, body) = match app.admit_inner(index, caller, parts) {
            Ok(admitted) => admitted,
            Err(response) => return done.answer(answer_of(&app, response)),
        };
        call.depth = depth + 1;
        call.until = Some(until);
        // The places of the route stay with the call until its answer, as for a request.
        let held: Held = (std::mem::take(&mut call.permits), inner);
        let _context = runtime.enter();
        match app.run(call, body) {
            Reply::Now(response) => {
                drop(held);
                done.answer(answer_of(&app, response));
            }
            Reply::Later(work) => drive(&runtime, app, work, until, held, done, switch),
        }
    }
}

/// Runs the work of a route that waits, on the network runtime, until the end of
/// the request that asks. Cancelling the call aborts the task; the completer then
/// answers `CANCELLED`.
fn drive(
    runtime: &tokio::runtime::Handle,
    app: Arc<Routes>,
    work: impl Future<Output = Response> + Send + 'static,
    until: Instant,
    held: Held,
    done: Completer,
    switch: &Arc<Switch>,
) {
    let task = runtime.spawn(async move {
        let ran = tokio::time::timeout_at(until.into(), work).await;
        drop(held);
        let response = ran.unwrap_or_else(|_| Response::from(Error::Deadline));
        done.answer(answer_of(&app, response));
    });
    switch.arm(move || task.abort());
}
