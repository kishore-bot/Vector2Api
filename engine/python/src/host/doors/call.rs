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
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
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
    /// The path with its query and the headers, for a `@raw` route.
    raw: Option<(String, Vec<u8>)>,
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
        (Some(Value::Text(kind)), Some(Value::Bytes(body))) if client || fuzz => {
            Some((kind.to_owned(), Bytes::copy_from_slice(body)))
        }
        _ => None,
    };
    let raw = match (more.get(3).map(|one| one.get()), more.get(4).map(|one| one.get())) {
        (Some(Value::Text(target)), Some(Value::Bytes(sent))) if client => Some((target.to_owned(), sent.to_vec())),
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
    Ok(Ask { number, handle, input: input.to_vec(), client, fuzz, form, raw })
}

/// The answer for a response of the app: `[status, body]`, in the error form of the app.
pub(super) fn answer_of(app: &Routes, response: Response) -> Answer {
    answer_with(app, response, false)
}

/// `[status, body]`, and for the test client the headers as a third value.
fn answer_with(app: &Routes, response: Response, headers: bool) -> Answer {
    let response = if response.status.is_client_error() || response.status.is_server_error() {
        app.format_error(response)
    } else {
        response
    };
    let status = i64::from(response.status.as_u16());
    let text = |bytes: &[u8]| Owned::Text(String::from_utf8_lossy(bytes).into_owned());
    let pair = |(name, value): &(HeaderName, HeaderValue)| Owned::List(vec![text(name.as_str().as_bytes()), text(value.as_bytes())]);
    let mut answer = vec![Owned::Int(status), Owned::Bytes(response.body)];
    if headers {
        answer.push(Owned::List(response.headers.iter().map(pair).collect()));
    }
    cell_answer(OK, Owned::List(answer))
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
    pub raw: Option<(String, Vec<u8>)>,
    /// A web path of a module, which only the test client reaches, by its path.
    pub web: bool,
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
        if self.web {
            return Ok(InnerParts { path: Vec::new(), query: String::new(), body: Vec::new(), headers: Vec::new() });
        }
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
        // -1 from the test client: `raw` says `METHOD /path` of a web path of a module.
        let web = ask.client && ask.number == -1;
        let mut ask = ask;
        let index = match (web, &mut ask.raw, self.app()) {
            (false, ..) => usize::try_from(ask.number).ok().filter(|&index| infos.get(index).is_some_and(|info| !info.hidden)),
            (true, Some((target, _)), Some(app)) => target.split_once(' ').map(|(method, rest)| (method.to_owned(), rest.to_owned())).and_then(|(method, rest)| {
                let path = rest.split_once('?').map_or(&*rest, |(path, _)| path);
                let found = app.number_of(&method, path).filter(|&index| index >= infos.len());
                *target = rest;
                found
            }),
            (true, ..) => None,
        };
        let Some(index) = index else {
            return Err(Stop::Call(failure(REFUSED, "E_NOT_FOUND", "no route has this number")));
        };
        // As an HTTP client gets it (the test client) it may be called.
        if !ask.client && !ask.fuzz && infos.get(index).is_some_and(|info| info.raw) {
            let message = match infos.get(index).is_some_and(|info| info.takes_raw) {
                true => "this route is @raw: only an HTTP client sends it a body and takes its bytes. It \
                         cannot be a tool or be called by a module: use @query or @command for that.",
                false => "this route answers HTML, text, bytes, a file or a redirect, which only an HTTP \
                          client takes. It cannot be a tool or be called by a module: return a DTO.",
            };
            let refused = error_response(StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION", message, &[]);
            return Err(Stop::App(refused));
        }
        let (form, raw, input) = (ask.form, ask.raw, ask.input);
        let target = Target { index, infos, input, handle: ask.handle, holder, client: ask.client, form, raw, web };
        if !ask.client && !ask.fuzz && target.infos.get(index).is_some_and(|info| info.cookie) {
            let message = "this route keeps a CookieSession in the browser, so only an HTTP client can use it: \
                           it cannot be a tool or be called by a module, which would lose what it saves. In a \
                           test, use client.get or client.post.";
            let refused = error_response(StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION", message, &[]);
            return Err(Stop::App(refused));
        }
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
        let (mut form, raw) = (target.form.take(), target.raw.take());
        // A `@raw` route and a web path get the request as it is, not as a form in
        // pieces. Any other route gets the headers that the test client adds.
        let whole = target.web || target.infos.get(target.index).is_some_and(|info| info.takes_raw);
        let added = raw.as_ref().filter(|_| !whole).map(|(_, sent)| headers_of(sent));
        let sent = raw.filter(|_| whole).and_then(|raw| Some((raw, form.take()?)));
        // The test client says what a request would get: a server reads no more than this.
        let most = read(&self.about).as_ref().map_or(usize::MAX, |about| about.max_body);
        let large = std::cell::Cell::new(false);
        let admitted = app.admit_inner(target.index, target.identity(), || {
            let mut parts = target.parts()?;
            large.set(target.client && parts.body.len() > most);
            parts.headers.extend(added.into_iter().flatten());
            Ok(parts)
        });
        let (mut call, body) = match admitted {
            Ok(admitted) => admitted,
            Err(mut response) => {
                if large.get() {
                    response = Response::from(Error::BodyTooLarge);
                }
                if target.client {
                    app.dress(target.index, &[], &mut response);
                }
                return done.answer(answer_of(&app, response));
            }
        };
        let mut body = body;
        if let Some(((target_path, headers), (kind, bytes))) = sent {
            let Some(request) = call.request.as_deref_mut() else {
                return done.answer(failure(FAILED, "args", "this route takes no raw body"));
            };
            if bytes.len() > call.max_body {
                let mut response = Response::from(Error::BodyTooLarge);
                app.dress(target.index, &[], &mut response);
                return done.answer(answer_of(&app, response));
            }
            as_sent(request, &target_path, &kind, &headers);
            body = bytes;
        }
        if let Some((kind, body)) = form {
            if body.len() > call.max_body {
                let mut response = Response::from(Error::BodyTooLarge);
                app.dress(target.index, &[], &mut response);
                return done.answer(answer_of(&app, response));
            }
            call.request = Some(sent_form(&runtime, &kind, body));
        }
        let client = target.client;
        if large.get() {
            let mut response = Response::from(Error::BodyTooLarge);
            app.dress(target.index, &[], &mut response);
            return done.answer(answer_of(&app, response));
        }
        let dressed = client.then(|| (target.index, call.path.clone()));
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
                done.answer(answer_with(&app, response, client));
            }
            Reply::Later(work) => {
                let work = async move {
                    let mut response = work.await;
                    if let Some((index, path)) = dressed {
                        // A file that is sent in pieces: the test client gets it whole.
                        gather(&mut response).await;
                        // The app is held by the task that runs this.
                        app_of.dress(index, &path, &mut response);
                    }
                    response
                };
                drive(&runtime, (app, client), work, until, held, done, switch);
            }
        }
    }
}

/// The most bytes of a file that the test client takes.
const MOST_GATHERED: usize = 64 << 20;

/// The pieces of an answer as its body, as a client would have them at the end.
/// A file that broke off or is too large is a failure, never a short answer.
async fn gather(response: &mut Response) {
    let Some(mut parts) = response.parts.take() else { return };
    let mut body = response.body.to_vec();
    loop {
        match parts.next().await {
            None => break,
            Some(Ok(part)) if body.len() + part.len() <= MOST_GATHERED => body.extend_from_slice(&part),
            Some(Ok(_)) => {
                let message = "the answer is over 64 MiB. Test it against a served app.";
                *response = error_response(StatusCode::PAYLOAD_TOO_LARGE, "E_TOO_LARGE", message, &[]);
                return;
            }
            Some(Err(_)) => {
                *response = Response::from(Error::Internal);
                return;
            }
        }
    }
    response.body = body.into();
}

fn pairs_of(sent: &serde_json::Value, place: &str) -> Vec<(String, String)> {
    let list = sent[place].as_array().cloned().unwrap_or_default();
    let pair = |one: serde_json::Value| Some((one[0].as_str()?.to_owned(), one[1].as_str()?.to_owned()));
    list.into_iter().filter_map(pair).collect()
}

/// The headers of `sent`, which the test client adds to a route.
fn headers_of(sent: &[u8]) -> Vec<(String, String)> {
    pairs_of(&serde_json::from_slice(sent).unwrap_or_default(), "headers")
}

/// Puts what the test sent in place of what a module call has: the path, the
/// query and every header.
fn as_sent(request: &mut RawRequest, target: &str, kind: &str, sent: &[u8]) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    request.path = path.into();
    request.query = query.into();
    request.headers = HeaderMap::new();
    let sent: serde_json::Value = serde_json::from_slice(sent).unwrap_or_default();
    let pairs = |place: &str| pairs_of(&sent, place);
    let cookies: Vec<String> = pairs("cookies").iter().map(|(name, value)| format!("{name}={value}")).collect();
    let mut headers = pairs("headers");
    if !cookies.is_empty() {
        headers.push(("cookie".into(), cookies.join("; ")));
    }
    if !kind.is_empty() {
        headers.push(("content-type".into(), kind.into()));
    }
    for (name, value) in headers {
        let read = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(&value));
        if let (Ok(name), Ok(value)) = read {
            request.headers.append(name, value);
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
    (app, client): (Arc<Routes>, bool),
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
        done.answer(answer_with(&app, response, client));
    });
    switch.arm(move || task.abort());
}
