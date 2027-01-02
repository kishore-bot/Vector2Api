//! A module's step before and after a handler of the app (`[door]`), such as a
//! payment. It wraps the operation of the route, so a request from outside, a
//! call of a module and a message of a live session all pass it.
//!
//! `before` gets `[handler, options, method, path, query, headers, asker, body]`.
//! It answers an INT, a ticket, to let the handler run, or `[status, headers,
//! body]` to answer instead. `after` gets `[ticket, status, body or NULL]` and is
//! asked exactly once for each ticket. It answers NULL to keep the answer of the
//! handler, `[headers]` to add headers to it, or `[status, headers, body]`.
//!
//! All of it runs as a task of its own: a client that leaves must not stop it
//! between the two steps.

use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use v2_abi::{Answer, Cell, Value, shape};
use v2_core::limits::Gate;
use v2_core::{Error, Response};
use v2_loader::{CallError, Owned, Set};
use v2_runtime::{Call, Reply};

use super::web_answer::{failed, head_of, headers_of};
use crate::host::who::verified;

/// Marked requests that run at once in one worker.
const RUNNING: usize = 1024;

/// The operation of a route.
pub(crate) type Inner = Box<dyn Fn(Call, Bytes) -> Reply + Send + Sync>;

/// The answer of a service of the step.
pub(crate) type Pending = Pin<Box<dyn Future<Output = Result<Answer, CallError>> + Send>>;

/// The two services of a module.
pub(crate) trait Services: Send + Sync {
    /// Asks `after` or `before`. None: the module is closed.
    fn ask(&self, after: bool, args: &Cell<'_>) -> Option<Pending>;
}

/// The services of an open module.
pub(crate) struct Opened {
    pub set: Weak<Set>,
    pub before: u32,
    pub after: u32,
}

impl Services for Opened {
    fn ask(&self, after: bool, args: &Cell<'_>) -> Option<Pending> {
        let service = if after { self.after } else { self.before };
        Some(Box::pin(self.set.upgrade()?.call(service, args)))
    }
}

/// The step of one route.
pub(crate) struct Around {
    pub services: Box<dyn Services>,
    /// `Unit.method`.
    pub handler: String,
    pub path: String,
    /// The headers that `before` gets.
    pub headers: Vec<String>,
    pub options: Vec<(String, Owned)>,
    pub deadline: Duration,
    /// Shared by all marked routes.
    pub seats: Arc<Gate>,
}

/// The places for [`Around::seats`].
pub(crate) fn seats() -> Arc<Gate> {
    Gate::new(RUNNING)
}

/// What `before` sees of the request, copied out of the call.
struct Seen {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
}

impl Around {
    /// The operation with the two steps around it.
    pub(crate) fn around(self, inner: Inner) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
        let step = Arc::new((self, inner));
        move |call: Call, body: Bytes| {
            let seen = match step.0.seen(&call) {
                Ok(seen) => seen,
                Err(error) => return Reply::Now(error.into()),
            };
            let step = Arc::clone(&step);
            Reply::Later(Box::pin(async move {
                let Some(seat) = step.0.seats.enter() else {
                    return Error::Busy.into();
                };
                let (send, receive) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let _seat = seat;
                    drop(send.send(run(&step.0, &step.1, seen, call, body).await));
                });
                receive.await.unwrap_or_else(|_| Error::Internal.into())
            }))
        }
    }

    /// A call of a module has no request: the step sees no header then.
    fn seen(&self, call: &Call) -> Result<Seen, Error> {
        let Some(raw) = call.request.as_deref() else {
            return Ok(Seen {
                method: String::new(),
                path: self.path.clone(),
                query: String::new(),
                headers: Vec::new(),
            });
        };
        let mut headers = Vec::new();
        for name in &self.headers {
            for value in raw.headers.get_all(name.as_str()) {
                let value = value.to_str().map_err(|_| Error::BadRequest)?;
                headers.push((name.clone(), value.to_owned()));
            }
        }
        Ok(Seen {
            method: raw.method.as_str().to_owned(),
            path: raw.path.to_string(),
            query: raw.query.to_string(),
            headers,
        })
    }
}

/// A text too long for a cell is NULL, which the service sees as missing.
fn text(value: &str) -> Cell<'_> {
    Cell::text(value).unwrap_or(Cell::NULL)
}

fn list<'a>(items: &'a [Cell<'a>]) -> Cell<'a> {
    Cell::list(items).unwrap_or(Cell::NULL)
}

fn option(value: &Owned) -> Cell<'_> {
    match value {
        Owned::Bool(value) => Cell::bool(*value),
        Owned::Int(value) => Cell::int(*value),
        Owned::Text(value) => text(value),
        // The rest is refused at the start.
        _ => Cell::NULL,
    }
}

/// Asks `before`. The cells borrow from the arguments, so they end with this call.
fn ask(around: &Around, seen: &Seen, call: &Call, body: &Bytes) -> Option<Pending> {
    let options: Vec<[Cell<'_>; 2]> =
        around.options.iter().map(|(name, value)| [text(name), option(value)]).collect();
    let options: Vec<Cell<'_>> = options.iter().map(|pair| list(pair)).collect();
    let headers: Vec<[Cell<'_>; 2]> =
        seen.headers.iter().map(|(name, value)| [text(name), text(value)]).collect();
    let headers: Vec<Cell<'_>> = headers.iter().map(|pair| list(pair)).collect();
    let who = verified(call.identity.clone(), call.access.clone());
    let permissions: Vec<Cell<'_>> =
        who.as_ref().map_or_else(Vec::new, |who| who.permissions().map(text).collect());
    let asker = who.as_ref().map(|who| {
        // No handle: the step asks nothing back in the name of the caller.
        [Cell::NULL, text(who.tenant()), text(who.user()), list(&permissions), Cell::bool(who.limited())]
    });
    let args = [
        text(&around.handler),
        list(&options),
        text(&seen.method),
        text(&seen.path),
        text(&seen.query),
        list(&headers),
        asker.as_ref().map_or(Cell::NULL, |items| list(items)),
        Cell::bytes(body).unwrap_or(Cell::NULL),
    ];
    around.services.ask(false, &list(&args))
}

/// Before, the handler, after.
async fn run(around: &Around, inner: &Inner, seen: Seen, call: Call, body: Bytes) -> Response {
    let Some(before) = ask(around, &seen, &call, &body) else {
        return Error::Busy.into();
    };
    let answer = match before.await {
        Ok(answer) => answer,
        Err(error) => return failed(&error),
    };
    let ticket = match cell_of(&answer) {
        Some(Value::Int(ticket)) => ticket,
        _ => return head_of(&answer, false, false).unwrap_or_else(|wrong| wrong),
    };
    let until = tokio::time::Instant::now() + around.deadline;
    let until = call.until.map_or(until, |end| until.min(end.into()));
    let handled = AssertUnwindSafe(async move {
        match inner(call, body) {
            Reply::Now(response) => response,
            Reply::Later(work) => work.await,
        }
    });
    let response = match tokio::time::timeout_at(until, handled.catch_unwind()).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => Error::Internal.into(),
        Err(_) => Error::Deadline.into(),
    };
    told(around, ticket, response).await
}

/// Asks `after`. The cells end with this call.
fn tell(around: &Around, ticket: i64, response: &Response) -> Option<Pending> {
    let args = [
        Cell::int(ticket),
        Cell::int(i64::from(response.status.as_u16())),
        Cell::bytes(&response.body).unwrap_or(Cell::NULL),
    ];
    around.services.ask(true, &list(&args))
}

fn cell_of(answer: &Answer) -> Option<Value<'_>> {
    (answer.shape() == shape::CELL).then(|| answer.cell())
}

/// Tells `after` how the handler ended. A step that fails gives no result away.
async fn told(around: &Around, ticket: i64, mut response: Response) -> Response {
    // A body in parts has no bytes to tell. It is a failure for the step, and it
    // is not sent: else it would be given away unpaid.
    if response.parts.is_some() {
        response = Error::Internal.into();
    }
    let Some(pending) = tell(around, ticket, &response) else {
        return Error::Busy.into();
    };
    let answer = match pending.await {
        Ok(answer) => answer,
        Err(error) => return failed(&error),
    };
    match cell_of(&answer) {
        None | Some(Value::Null) => response,
        Some(Value::List([added])) => match headers_of(added.get()) {
            Ok(added) => {
                response.headers.retain(|(name, _)| !added.iter().any(|(new, _)| new == name));
                response.headers.extend(added);
                response
            }
            Err(wrong) => wrong,
        },
        Some(_) => head_of(&answer, false, false).unwrap_or_else(|wrong| wrong),
    }
}

#[cfg(test)]
mod tests;
