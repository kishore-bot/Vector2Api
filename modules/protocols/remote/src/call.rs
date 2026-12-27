//! `remote.call/1`: one call of a contract of another service, with its repeats.
//!
//! A `@query` is sent again when nothing came back. A `@command` is sent again
//! only when it surely did not run; else the answer is `E_UNCERTAIN`.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONTENT_TYPE, HOST};
use http::{Method, Request, Response};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::time::{Instant, sleep, timeout_at};
use v2_sdk::{Args, Call, Error, Host, Level, Reply, Val, Work};

use crate::compat;
use crate::listener::{CALL, CODE, DESCRIBE, MOST_HEADERS, NOT_RUN};
use crate::pool::{Address, Conn, Peer};
use crate::state::{Outcome, Running, State};
use crate::statement::{self, Claims, MOST_DEPTH};

/// The longest wait for a new connection.
const CONNECT: Duration = Duration::from_secs(2);
/// Attempts of one call, when the repeats of the peer allow them.
pub(crate) const ATTEMPTS: usize = 3;
/// The description of a peer is never longer.
const DESCRIPTION: usize = 1 << 20;

pub(crate) struct Ask<'a> {
    contract: &'a str,
    pub(crate) method: String,
    writes: bool,
    claims: Claims,
    body: Bytes,
    pub(crate) until: Instant,
    pub(crate) most: usize,
}

pub(crate) enum Failed {
    /// The method surely did not run.
    NotSent(String),
    /// It may have run.
    Lost(String),
    /// Sending it again cannot help: the two services do not fit.
    Never(String),
}

fn outcome(code: &str, message: impl Into<String>) -> Outcome {
    Outcome {
        code: code.into(),
        message: message.into(),
        body: Vec::new(),
    }
}

/// Gives the count of calls in flight back.
pub(crate) struct Busy<'a>(&'a AtomicUsize);

impl<'a> Busy<'a> {
    pub(crate) fn new(count: &'a AtomicUsize) -> (Self, usize) {
        let before = count.fetch_add(1, Relaxed);
        (Self(count), before)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// `[service, contract, method, writes, tag, tenant, user, permissions, left_ms,
/// depth, body, traceparent]`: what `remote.call/1` and `remote.flow/1` take.
pub(crate) fn read_ask<'a>(args: &Args<'a>, most: usize) -> Result<(&'a str, Ask<'a>), Error> {
    let (service, contract) = (args.text(0)?, args.text(1)?);
    let list = args.list(7)?;
    let permissions = (0..list.len()).map(|at| list.text(at).map(str::to_owned));
    let depth = u8::try_from(args.int(9)?).unwrap_or(u8::MAX);
    let left = u64::try_from(args.int(8)?).unwrap_or(0);
    let ask = Ask {
        contract,
        method: format!("{contract}.{}", args.text(2)?),
        writes: args.bool(3)?,
        claims: Claims {
            tag: args.text(4)?.into(),
            tenant: args.text(5)?.into(),
            user: args.text(6)?.into(),
            permissions: permissions.collect::<Result<_, _>>()?,
            depth,
            trace: args.text(11)?.into(),
        },
        body: Bytes::copy_from_slice(args.bytes(10)?),
        until: Instant::now() + Duration::from_millis(left),
        most,
    };
    Ok((service, ask))
}

/// What is refused before anything is sent.
pub(crate) fn early(ask: &Ask<'_>) -> Option<Outcome> {
    if ask.claims.depth > MOST_DEPTH {
        Some(outcome("E_UNAVAILABLE", "more than 8 calls between services: do they call each other in a circle?"))
    } else if ask.body.len() > ask.most {
        Some(outcome("E_TOO_LARGE", "the arguments are larger than [remote] max_message"))
    } else if ask.until <= Instant::now() {
        Some(outcome("E_DEADLINE", "no time is left for the call"))
    } else {
        None
    }
}

/// The wait before a repeat.
pub(crate) fn pause(attempt: usize) -> Duration {
    let mut random = [0; 1];
    let _ = SystemRandom::new().fill(&mut random);
    Duration::from_millis(5 * attempt as u64 + u64::from(random[0]) % 20)
}

/// The answer is `[code, message, body]`.
pub(crate) fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let running = state.running()?;
        let args = call.args()?;
        let (service, ask) = read_ask(&args, state.config.max_message)?;
        let peer = running
            .peers
            .get(service)
            .ok_or_else(|| Error::failed("no_service", "there is no such service"))?;
        let answer = match early(&ask) {
            Some(refused) => refused,
            None => run(running, peer, &ask, state.config.max_inflight, state.host).await,
        };
        Ok(Reply::Value(Val::list([
            Val::from(answer.code),
            Val::from(answer.message),
            Val::from(answer.body),
        ])))
    })
}

async fn run(running: &Running, peer: &Peer, ask: &Ask<'_>, most: usize, host: Host) -> Outcome {
    // Addresses and errors of the network are for the log, never for a client.
    let hidden = |code: &str, why: &str| {
        host.log(Level::Warn, &format!("remote: {} of {}: {why}", ask.method, peer.name));
        let message = match code {
            "E_UNCERTAIN" => format!("{} did not answer, so it may or may not be done", peer.name),
            _ => format!("{} cannot be reached", peer.name),
        };
        outcome(code, message)
    };
    let (_busy, before) = Busy::new(&peer.inflight);
    if before >= most {
        return outcome("E_UNAVAILABLE", format!("too many calls of {} wait already", peer.name));
    }
    peer.earn();
    let mut attempt = 1;
    loop {
        let Some(address) = peer.pick() else {
            return outcome("E_UNAVAILABLE", format!("{} failed again and again; it gets a pause", peer.name));
        };
        let failed = match attempt_once(running, peer, &address, ask, host).await {
            Ok(answer) => {
                address.worked();
                return answer;
            }
            Err(failed) => failed,
        };
        let (again, why, code) = match failed {
            Failed::Never(why) => return hidden("E_UNAVAILABLE", &why),
            Failed::NotSent(why) => (true, why, "E_UNAVAILABLE"),
            // The line that keeps a @command from running twice: after it was
            // sent, only a query is ever sent again.
            Failed::Lost(why) if ask.writes => (false, why, "E_UNCERTAIN"),
            Failed::Lost(why) => (true, why, "E_UNAVAILABLE"),
        };
        address.failed();
        let pause = pause(attempt);
        if !again || attempt == ATTEMPTS || Instant::now() + pause >= ask.until || !peer.may_repeat() {
            return hidden(code, &why);
        }
        sleep(pause).await;
        attempt += 1;
    }
}

/// Connects, compares what both sides say and sends one signed request to
/// `path`. `flows`: the connection of flows, and how many it may carry.
pub(crate) async fn request(
    running: &Running,
    peer: &Peer,
    address: &Address,
    ask: &Ask<'_>,
    path: &str,
    flows: Option<usize>,
) -> Result<Response<Incoming>, Failed> {
    let late = || format!("{} did not answer in time", peer.name);
    // Short, so that one dead address leaves time for the next one.
    let soon = ask.until.min(Instant::now() + CONNECT);
    let conn = timeout_at(soon, address.connect(&peer.name, &running.identity.client, flows))
        .await
        .map_err(|_| Failed::NotSent(late()))?
        .map_err(Failed::NotSent)?;
    timeout_at(ask.until, compare(running, peer, address, &conn, ask.contract))
        .await
        .map_err(|_| Failed::NotSent(late()))??;
    let left = ask.until.saturating_duration_since(Instant::now());
    let left = u64::try_from(left.as_millis()).unwrap_or(0);
    // A new statement for each attempt: its nonce is used once.
    let statement = statement::make(&running.identity, &peer.name, &running.access, &ask.method, &ask.body, &ask.claims, left)
        .ok_or_else(|| Failed::Never("cannot sign the statement".into()))?;
    // Refused here: the server would refuse it without saying that nothing ran.
    if statement.len() as u64 > MOST_HEADERS / 2 {
        return Err(Failed::Never("the caller has too many permissions to send along".into()));
    }
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("https://{}{path}", address.authority))
        .header(statement::HEADER, statement)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(ask.body.clone()))
        .map_err(|error| Failed::Never(error.to_string()))?;
    let mut sender = conn.sender.clone();
    timeout_at(ask.until, sender.ready())
        .await
        .map_err(|_| Failed::NotSent(late()))?
        .map_err(|error| Failed::NotSent(error.to_string()))?;
    let response = match timeout_at(ask.until, sender.try_send_request(request)).await {
        Err(_) => return Err(Failed::Lost(late())),
        Ok(Err(mut error)) => {
            // hyper gives the request back only when no byte of it left.
            let unsent = error.take_message().is_some();
            let why = error.into_error().to_string();
            return Err(if unsent { Failed::NotSent(why) } else { Failed::Lost(why) });
        }
        Ok(Ok(response)) => response,
    };
    Ok(response)
}

async fn attempt_once(running: &Running, peer: &Peer, address: &Address, ask: &Ask<'_>, host: Host) -> Result<Outcome, Failed> {
    let (_busy, _) = Busy::new(&address.inflight);
    let late = || format!("{} did not answer in time", peer.name);
    let response = request(running, peer, address, ask, CALL, None).await?;
    let status = response.status();
    let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok());
    let code = header(CODE).map(str::to_owned);
    let not_run = header(NOT_RUN).is_some();
    let body = Limited::new(response.into_body(), ask.most);
    let body = timeout_at(ask.until, body.collect())
        .await
        .map_err(|_| Failed::Lost(late()))?
        .map_err(|error| Failed::Lost(error.to_string()))?
        .to_bytes();
    let message = || String::from_utf8_lossy(&body).into_owned();
    match code {
        None if status.is_success() => Ok(Outcome {
            code: String::new(),
            message: String::new(),
            body: body.to_vec(),
        }),
        Some(_) if not_run && status.as_u16() == 503 => Err(Failed::NotSent(message())),
        // A refusal of the listener says how the app is split.
        Some(code) if status.as_u16() == 403 => {
            host.log(Level::Warn, &format!("remote: {} refused {}: {}", peer.name, ask.method, message()));
            Ok(outcome(&code, format!("{} refused the call", peer.name)))
        }
        Some(code) => Ok(outcome(&code, message())),
        // The server itself refused it before any route: overload or a limit.
        None => Err(Failed::Lost(format!("{} answered {status}", peer.name))),
    }
}

/// Compares once on each connection what both sides say about a contract.
async fn compare(running: &Running, peer: &Peer, address: &Address, conn: &Conn, contract: &str) -> Result<(), Failed> {
    let done = |conn: &Conn| {
        let checked = conn.checked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        checked.contains(contract)
    };
    if done(conn) {
        return Ok(());
    }
    let not_sent = |why: String| Failed::NotSent(why);
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("https://{}{DESCRIBE}", address.authority))
        .header(HOST, &address.authority)
        .body(Full::new(Bytes::new()))
        .map_err(|error| Failed::Never(error.to_string()))?;
    let mut sender = conn.sender.clone();
    sender.ready().await.map_err(|error| not_sent(error.to_string()))?;
    let response = sender.send_request(request).await.map_err(|error| not_sent(error.to_string()))?;
    if !response.status().is_success() {
        return Err(not_sent(format!("{} cannot describe itself yet", peer.name)));
    }
    let body = Limited::new(response.into_body(), DESCRIPTION).collect().await;
    let body = body.map_err(|error| not_sent(error.to_string()))?.to_bytes();
    let theirs: serde_json::Value =
        serde_json::from_slice(&body).map_err(|error| not_sent(error.to_string()))?;
    compat::check(contract, &running.access, &running.contracts, &theirs)
        .map_err(|why| Failed::Never(format!("{} and this service do not fit: {why}", peer.name)))?;
    let mut checked = conn.checked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    checked.insert(contract.into());
    Ok(())
}
