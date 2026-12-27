//! `engine.call/1`: runs a route of the app for a module, as a request from outside
//! would run. Arguments: `[number INT, handle INT or NULL, input BYTES]`, where
//! `input` is one JSON object by the names of the handler's parameters. The answer
//! is `[status INT, body BYTES]`, also for a refusal of the checks. A fourth value
//! `true` asks for the answer as an HTTP client gets it, with the status of
//! `success=` and the wrapper; without it a module gets the data alone.

use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use v2_abi::{Answer, Cell, FAILED, OK, REFUSED, Value};
use v2_core::error::error_response;
use v2_core::limits::Permit;
use v2_core::{Error, Response};
use v2_security::Identity;
use v2_loader::{Completer, Holder, Owned, Switch, attach_handle, cell_answer, failure, handle_holder};
use v2_runtime::{App as Routes, BodyPieces, InnerParts, RawRequest, Reply, Service};
use v2_schema::split_input;

use super::info::Info;
use super::{Engine, read};

/// The most module calls that lead to one another.
const MAX_DEPTH: u8 = 8;

/// The arguments of a call, read and copied: the cells end when the call returns.
struct Ask {
    number: i64,
    handle: Option<u64>,
    input: Vec<u8>,
    client: bool,
    /// The fuzz run of the module `testing`: the data alone, of any route.
    fuzz: bool,
    /// The content type and the body of a form, from the test client.
    form: Option<(String, Bytes)>,
}

fn parse(args: &Cell<'_>) -> Result<Ask, &'static str> {
    let Value::List(items) = args.get() else {
        return Err("engine.call takes a list: [number, handle, input]");
    };
    let [number, handle, input, more @ ..] = items else {
        return Err("engine.call takes three values: [number, handle, input]");
    };
    let client = more.first().is_some_and(|one| matches!(one.get(), Value::Bool(true)));
    let fuzz = more.first().is_some_and(|one| matches!(one.get(), Value::Text("fuzz")));
    let form = match (more.get(1).map(|one| one.get()), more.get(2).map(|one| one.get())) {
        (Some(Value::Text(kind)), Some(Value::Bytes(body))) if client => {
            Some((kind.to_owned(), Bytes::copy_from_slice(body)))
        }
        _ => None,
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
    Ok(Ask { number, handle, input: input.to_vec(), client, fuzz, form })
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
type Held = ([Option<Permit>; 3], Permit);

/// The route that `[number, handle, input]` names, and who asks for it.
pub(super) struct Target {
    pub index: usize,
    pub infos: Arc<[Info]>,
    pub input: Vec<u8>,
    pub handle: Option<u64>,
    /// The request that asks, from its handle. Never from the module's own words.
    pub holder: Option<Holder>,
    /// The answer goes as to an HTTP client.
    pub client: bool,
    pub form: Option<(String, Bytes)>,
}

impl Target {
    pub(super) fn identity(&self) -> Option<Arc<Identity>> {
        self.holder.as_ref().map(|holder| holder.who.identity.clone())
    }

    pub(super) fn depth(&self) -> u8 {
        self.holder.as_ref().map_or(0, |holder| holder.depth)
    }

    /// The request parts of the input, by the parameters of the route.
    pub(super) fn parts(&self) -> Result<InnerParts, String> {
        let parts = split_input(&self.input, &self.infos[self.index].params)?;
        Ok(InnerParts { path: parts.path, query: parts.query, body: parts.body, headers: parts.headers })
    }
}

/// Why a route is not run.
pub(super) enum Stop {
    /// A failed call: the module gets no status.
    Call(Answer),
    /// A refusal of the app, with its status and body.
    App(Response),
}

pub(super) fn ended() -> Answer {
    failure(REFUSED, "E_FORBIDDEN", "the request that asks has ended")
}

impl Engine {
    /// Reads the arguments of `engine.call/1` or `engine.open/1` (`usage` names it)
    /// and finds the route, under the checks that are the same for both.
    pub(super) fn target(&self, args: &Cell<'_>) -> Result<Target, Stop> {
        let ask = parse(args).map_err(|message| Stop::Call(failure(FAILED, "args", message)))?;
        let holder: Option<Holder> = match ask.handle {
            None => None,
            Some(handle) => Some(handle_holder(handle).ok_or_else(|| Stop::Call(ended()))?),
        };
        let infos = read(&self.infos).clone();
        // Only the listed routes: the web paths of modules come after them.
        let index = usize::try_from(ask.number).ok().filter(|&index| infos.get(index).is_some_and(|info| !info.hidden));
        let Some(index) = index else {
            return Err(Stop::Call(failure(REFUSED, "E_NOT_FOUND", "no route has this number")));
        };
        // As an HTTP client gets it (the test client) it may be called.
        if !ask.client && !ask.fuzz && infos[index].raw {
            let message = "this route answers HTML, text, bytes, a file or a redirect, which only an HTTP \
                           client takes. It cannot be a tool or be called by a module: return a DTO.";
            let refused = error_response(StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION", message, &[]);
            return Err(Stop::App(refused));
        }
        let form = ask.form;
        let target = Target { index, infos, input: ask.input, handle: ask.handle, holder, client: ask.client, form };
        if target.depth() >= MAX_DEPTH {
            let message = "8 module calls already lead to this one. A route calls itself through a module.";
            let refused = error_response(StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION", message, &[]);
            return Err(Stop::App(refused));
        }
        Ok(target)
    }

    pub(super) fn call(&self, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        let (Some(app), Some(runtime)) = (self.app(), self.runtime()) else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let mut target = match self.target(args) {
            Ok(target) => target,
            Err(Stop::Call(answer)) => return done.answer(answer),
            Err(Stop::App(response)) => return done.answer(answer_of(&app, response)),
        };
        // The end of the request that asks. A stream has none, so its calls get their own.
        let until = target
            .holder
            .as_ref()
            .and_then(|holder| holder.until)
            .unwrap_or_else(|| Instant::now() + self.deadline());
        let Some(inner) = self.inner.enter() else {
            return done.answer(answer_of(&app, Response::from(Error::Busy)));
        };
        if let Some(handle) = target.handle
            && !attach_handle(handle, switch)
        {
            return done.answer(ended());
        }
        let form = target.form.take();
        let admitted = app.admit_inner(target.index, target.identity(), || target.parts());
        let (mut call, body) = match admitted {
            Ok(admitted) => admitted,
            Err(mut response) => {
                if target.client {
                    app.dress(target.index, &[], &mut response);
                }
                return done.answer(answer_of(&app, response));
            }
        };
        if let Some((kind, body)) = form {
            if body.len() > call.max_body {
                let mut response = Response::from(Error::BodyTooLarge);
                app.dress(target.index, &[], &mut response);
                return done.answer(answer_of(&app, response));
            }
            call.request = Some(sent_form(&runtime, &kind, body));
        }
        let dressed = target.client.then(|| (target.index, call.path.clone()));
        call.depth = target.depth() + 1;
        call.until = Some(until);
        // The places of the route stay with the call until its answer, as for a request.
        let held: Held = (std::mem::take(&mut call.permits), inner);
        let _context = runtime.enter();
        let app_of = app.clone();
        match app.run(call, body) {
            Reply::Now(mut response) => {
                drop(held);
                if let Some((index, path)) = dressed {
                    app.dress(index, &path, &mut response);
                }
                done.answer(answer_of(&app, response));
            }
            Reply::Later(work) => {
                let work = async move {
                    let mut response = work.await;
                    if let Some((index, path)) = dressed {
                        // The app is held by the task that runs this.
                        app_of.dress(index, &path, &mut response);
                    }
                    response
                };
                drive(&runtime, app, work, until, held, done, switch);
            }
        }
    }
}

/// The body of a form as a route reads one, for the test client: one piece.
fn sent_form(runtime: &tokio::runtime::Handle, kind: &str, body: Bytes) -> Box<RawRequest> {
    let (pieces, mut demands) = BodyPieces::channel();
    runtime.spawn(async move {
        let mut body = Some(body);
        while let Some(demand) = demands.recv().await {
            let _ = demand.send(Ok(body.take()));
        }
    });
    let mut headers = HeaderMap::new();
    if let Ok(kind) = HeaderValue::from_str(kind) {
        headers.insert(CONTENT_TYPE, kind);
    }
    Box::new(RawRequest {
        method: Method::POST,
        path: "".into(),
        query: "".into(),
        headers,
        body: Bytes::new(),
        flow: true,
        pieces: Some(pieces),
        params: Vec::new(),
    })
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
