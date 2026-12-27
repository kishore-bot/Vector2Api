//! The side that is called: `remote.start/1` opens the listener for services,
//! `remote.next/1` and `remote.done/1` give its calls to the app.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, StatusCode, Uri};
use rustls::pki_types::CertificateDer;
use tokio::net::TcpListener;
use v2_core::Response;
use v2_runtime::{App, Call as Request, Reply as Answer, Route};
use v2_sdk::{Call, Error, Reply, Val, Work};
use v2_transport::protocol::Protocols;
use v2_transport::{Limits, PEER_CERTIFICATE, Sessions, TcpOptions, TcpServer};

use crate::identity::{self, Identity};
use crate::pool::Peer;
use crate::state::{Item, Job, Once, Outcome, Running, State};
use crate::statement;

/// Room for the statement and the certificate of a request.
pub const MOST_HEADERS: u64 = 64 * 1024;
pub const CALL: &str = "/v2/call";
pub const DESCRIBE: &str = "/v2/describe";
/// The code of a refusal or failure.
pub const CODE: &str = "v2-code";
/// Set when the method surely did not run, so the call may be sent again.
pub const NOT_RUN: &str = "v2-not-run";

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("remote", format!("[remote] {message}"))
}

/// `[name, [[service, [url]]], contracts, access, [[peer, contract]]]`
pub(crate) fn start(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let name = args.text(0)?.to_owned();
        let mut services = HashMap::new();
        let list = args.list(1)?;
        for at in 0..list.len() {
            let one = list.list(at)?;
            let urls = one.list(1)?;
            let urls = (0..urls.len()).map(|at| urls.text(at).map(str::to_owned));
            services.insert(one.text(0)?.to_owned(), urls.collect::<Result<Vec<_>, _>>()?);
        }
        let contracts = serde_json::from_str(args.text(2)?).map_err(refuse)?;
        let access = args.text(3)?.to_owned();
        let mut allowed = HashSet::new();
        let list = args.list(4)?;
        for at in 0..list.len() {
            let one = list.list(at)?;
            allowed.insert((one.text(0)?.to_owned(), one.text(1)?.to_owned()));
        }
        let names: Vec<String> = services.keys().cloned().collect();
        let identity = Identity::load(&state.config, &name, &names)?;
        let own = services.get(&name).and_then(|urls| urls.first());
        let own = own.ok_or_else(|| refuse(format!("there is no [services.{name}]")))?;
        let port = own.parse::<Uri>().ok().filter(|url| url.scheme_str() == Some("https"));
        let port = port.and_then(|url| url.port_u16());
        let port = port.ok_or_else(|| refuse(format!("write url of {name} as https://host:port, not {own}")))?;
        let mut peers = HashMap::new();
        for (peer, urls) in services.into_iter().filter(|(peer, _)| *peer != name) {
            peers.insert(peer.clone(), Arc::new(Peer::new(peer, &urls).map_err(refuse)?));
        }
        let tls = identity.server.clone_identity();
        let running = Running::new(identity, peers, contracts, access, allowed);
        if state.running.set(running).is_err() {
            return Err(refuse("remote.start was called twice"));
        }
        let address = format!("{}:{port}", state.config.host);
        let socket = TcpListener::bind(&address)
            .await
            .map_err(|error| refuse(format!("cannot listen for services on {address}: {error}")))?;
        let limits = limits(state);
        let sessions = Arc::new(Sessions::of(&limits));
        let app = routes(&call)?;
        let options = TcpOptions {
            http: true,
            protocols: Protocols::default(),
        };
        let mut server = TcpServer::serve_on(socket, tls, limits, app, sessions, options).map_err(refuse)?;
        let host = call.host().clone();
        call.background(async move {
            // New calls go to another copy; those that run get the drain time.
            host.stopping().await;
            server.stop();
            server.finished().await;
        })?;
        Ok(Reply::Nothing)
    })
}

fn limits(state: &State) -> Limits {
    let peers = state.running.get().map_or(1, |running| running.peers.len().max(1));
    Limits {
        max_body_bytes: state.config.max_message,
        // The statement names every permission of the caller.
        max_header_bytes: MOST_HEADERS,
        max_inflight: state.config.max_inflight * peers,
        // Every peer is one address or a few, and carries many users.
        tcp_connections_per_address: 256,
        // A peer with one connection reaches its whole share; one more describes.
        max_streams_per_connection: u32::try_from(state.config.max_inflight).unwrap_or(u32::MAX).saturating_add(1),
        // Each call has what is left of the deadline of the first request.
        request_deadline: Duration::from_secs(3600),
        ..Limits::default()
    }
}

/// The two paths of the listener. Both need a client certificate, which the
/// handshake has checked against the authority of the app.
fn routes(call: &Call<State>) -> Result<Arc<App>, Error> {
    let shared = Shared {
        running: call.instance().running.clone(),
        max_inflight: call.instance().config.max_inflight,
        max_message: call.instance().config.max_message,
    };
    let most = call.instance().config.max_message;
    let calls = shared.clone();
    let call_route = Route::new(Method::POST, CALL, move |request: Request, _: Bytes| calls.call(request))
        .request(true)
        .max_body(most);
    let describe = Route::new(Method::GET, DESCRIBE, move |_: Request, _: Bytes| Answer::Now(shared.describe()));
    let app = App::new(vec![call_route, describe]).map_err(refuse)?;
    Ok(Arc::new(app))
}

#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) running: Arc<OnceLock<Running>>,
    pub(crate) max_inflight: usize,
    pub(crate) max_message: usize,
}

/// An answer that is no success. `not_run`: the method did not start.
fn failure(status: StatusCode, code: &str, message: &str, not_run: bool) -> Response {
    let mut response = Response::json(message.as_bytes().to_vec());
    response.status = status;
    if let Ok(code) = HeaderValue::from_str(code) {
        response = response.header(HeaderName::from_static(CODE), code);
    }
    if not_run {
        response = response.header(HeaderName::from_static(NOT_RUN), HeaderValue::from_static("1"));
    }
    response
}

/// Tells the app that nobody waits any more, when the peer drops its request.
struct Waiting {
    running: Arc<OnceLock<Running>>,
    id: u64,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(running) = self.running.get()
            && running.forget(self.id)
        {
            let _ = running.queue.try_send(Item::Cancel(self.id));
        }
    }
}

impl Shared {
    fn describe(&self) -> Response {
        let Some(running) = self.running.get() else {
            return failure(StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE", "not started", true);
        };
        let described = serde_json::json!({"access": running.access, "contracts": running.contracts});
        Response::json(described.to_string().into_bytes())
    }

    fn call(&self, mut request: Request) -> Answer {
        let shared = self.clone();
        let Some(raw) = request.request.take() else {
            return Answer::Now(failure(StatusCode::BAD_REQUEST, "E_VALIDATION", "no request", true));
        };
        Answer::Later(Box::pin(async move {
            match serve(&shared, &raw.headers, &raw.body).await {
                Ok(response) | Err(response) => response,
            }
        }))
    }
}

pub(crate) async fn serve(shared: &Shared, headers: &http::HeaderMap, body: &[u8]) -> Result<Response, Response> {
    let unavailable = |why: &str| failure(StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE", why, true);
    let forbidden = |why: &str| failure(StatusCode::FORBIDDEN, "E_FORBIDDEN", why, true);
    let running = shared.running.get().ok_or_else(|| unavailable("not started"))?;
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    // Written by the server from the handshake, over anything the peer wrote.
    let certificate = text(PEER_CERTIFICATE).and_then(|value| STANDARD.decode(value).ok());
    let certificate = CertificateDer::from(certificate.ok_or_else(|| forbidden("no certificate"))?);
    let mut named = running.peers.keys().filter(|name| identity::names(&certificate, name));
    let (Some(peer), None) = (named.next(), named.next()) else {
        return Err(forbidden("the certificate is not of one service of this app"));
    };
    let header = text(statement::HEADER).ok_or_else(|| forbidden("no statement"))?;
    let me = &running.identity.name;
    let found = statement::open(header, &certificate, peer, me, body).map_err(forbidden)?;
    // The rules are looked up by permission name, so both must have the same.
    if found.access != statement::hash(running.access.as_bytes()) {
        return Err(unavailable("Access(roles=..., rules=...) is not the same in both services"));
    }
    let (contract, method) = found.method.split_once('.').ok_or_else(|| forbidden("no method"))?;
    if !running.allowed.contains(&(peer.clone(), contract.to_owned())) {
        return Err(forbidden(&format!(
            "no feature of {peer} names the feature of {contract} in needs=, so it may not call it"
        )));
    }
    let Some(described) = running.contracts.get(contract).and_then(|one| one.get(method)) else {
        return Err(forbidden(&format!("{me} has no {contract}.{method}")));
    };
    let writes = described.get("writes").and_then(serde_json::Value::as_bool).unwrap_or(true);
    // A read may be repeated; a command runs for one statement once.
    if writes {
        match running.use_once(&found.nonce, found.ends, statement::now_ms()) {
            Once::First => {}
            Once::Again => return Err(forbidden("this statement was used already")),
            Once::Full => return Err(unavailable("too many commands in the last seconds")),
        }
    }
    let _seat = running
        .seat(peer, shared.max_inflight)
        .ok_or_else(|| unavailable("too many calls of this service at once"))?;
    let id = running.id();
    let answer = running.wait_for(id);
    let _waiting = Waiting { running: shared.running.clone(), id };
    let left = Duration::from_millis(found.left_ms);
    let job = Job {
        id,
        contract: contract.into(),
        method: method.into(),
        tag: found.tag,
        tenant: found.tenant,
        user: found.user,
        permissions: found.permissions,
        left_ms: found.left_ms,
        depth: found.depth,
        writes,
        body: body.to_vec(),
    };
    running
        .queue
        .try_send(Item::Call(Box::new(job)))
        .map_err(|_| unavailable("too many calls wait"))?;
    // From here the method may run, so no failure says that it did not.
    let lost = |code: &str, why: &str| failure(StatusCode::BAD_GATEWAY, code, why, false);
    let outcome = tokio::time::timeout(left, answer)
        .await
        .map_err(|_| {
            let code = if writes { "E_UNCERTAIN" } else { "E_DEADLINE" };
            lost(code, "the call took longer than what was left of the deadline")
        })?
        .map_err(|_| lost("E_UNCERTAIN", "the service stopped before it answered"))?;
    let Outcome { code, message, body } = outcome;
    if !code.is_empty() {
        return Err(failure(StatusCode::BAD_REQUEST, &code, &message, false));
    }
    if body.len() > shared.max_message {
        let code = if writes { "E_UNCERTAIN" } else { "E_TOO_LARGE" };
        return Err(lost(code, "the answer is larger than [remote] max_message"));
    }
    Ok(Response::json(body))
}

/// The next call of another service, `["cancel", id]`, or NULL at the stop.
pub(crate) fn next(call: Call<State>) -> Work {
    Box::pin(async move {
        let running = call.instance().running()?;
        let item = tokio::select! {
            item = async { running.taken.lock().await.recv().await } => item,
            () = call.host().drained() => None,
        };
        Ok(match item {
            None => Reply::Nothing,
            Some(Item::Cancel(id)) => Reply::Value(Val::list([Val::from("cancel"), Val::Int(id as i64)])),
            Some(Item::Call(job)) => {
                let job = *job;
                let permissions = job.permissions.into_iter().map(Val::from);
                Reply::Value(Val::list([
                    Val::from("call"),
                    Val::Int(job.id as i64),
                    Val::from(job.contract),
                    Val::from(job.method),
                    Val::from(job.tag),
                    Val::from(job.tenant),
                    Val::from(job.user),
                    Val::list(permissions),
                    Val::Int(i64::try_from(job.left_ms).unwrap_or(i64::MAX)),
                    Val::Int(i64::from(job.depth)),
                    Val::from(job.body),
                    Val::Bool(job.writes),
                ]))
            }
        })
    })
}

/// `[id, code, message, body]`: how a call of `remote.next/1` ended.
pub(crate) fn done(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let outcome = Outcome {
            code: args.text(1)?.into(),
            message: args.text(2)?.into(),
            body: args.bytes(3)?.to_vec(),
        };
        call.instance().running()?.answer(args.int(0)? as u64, outcome);
        Ok(Reply::Nothing)
    })
}

