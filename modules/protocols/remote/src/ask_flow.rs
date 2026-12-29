//! `remote.flow/1`: a method of another service that answers `Flow[T]`.
//!
//! Its items are texts for `vector2._remote_flows`: `i` and the JSON of an item,
//! `.` at the end, or `e`, the class of the error, a new line and the message. A
//! flow that stops without `.` or `e` was cut. The call is sent again only
//! before the other side has accepted it, so no item comes twice.

use std::time::Duration;

use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use tokio::time::{Instant, sleep, timeout_at};
use v2_sdk::{Call, Error, Host, Level, Out, Reply, Work};

use crate::call::{ATTEMPTS, Ask, Busy, Failed, early, pause, read_ask, request};
use crate::frames::{Frame, Frames};
use crate::listener::{CODE, FLOW, NOT_RUN};
use crate::pool::{Address, Peer};
use crate::state::{Running, State};

/// The most of a refusal that is read.
const REFUSAL: usize = 64 * 1024;

/// Why the flow stops before its end.
enum Stop {
    /// The class of the error, or its code, and the message.
    Say(String, String),
    /// The reader left.
    Gone,
}

fn say(code: &str, message: impl Into<String>) -> Stop {
    Stop::Say(code.into(), message.into())
}

pub(crate) fn flow(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let running = state.running()?;
        let args = call.args()?;
        let (service, ask) = read_ask(&args, state.config.max_message)?;
        let peer = running
            .peers
            .get(service)
            .ok_or_else(|| Error::failed("no_service", "there is no such service"))?;
        let idle = Duration::from_secs(state.config.flow_idle);
        let (_seat, before) = Busy::new(&peer.flows);
        let found = if let Some(refused) = early(&ask) {
            Err(Stop::Say(refused.code, refused.message))
        } else if before >= state.config.max_flows {
            Err(say("E_UNAVAILABLE", format!("too many flows of {} are open already", peer.name)))
        } else {
            match open(running, peer, &ask, state.config.max_flows, state.host).await {
                Ok(body) => pour(peer, body, ask.until, idle, ask.most, &mut out).await,
                Err(stop) => Err(stop),
            }
        };
        let last = match found {
            Ok(()) => ".".to_owned(),
            Err(Stop::Say(code, message)) => format!("e{code}\n{message}"),
            Err(Stop::Gone) => return Ok(Reply::Nothing),
        };
        // A reader that left needs no last word.
        let _ = out.send(last).await;
        Ok(Reply::Nothing)
    })
}

/// Until the other side has accepted the call, as for any `@query`.
async fn open(running: &Running, peer: &Peer, ask: &Ask<'_>, flows: usize, host: Host) -> Result<Incoming, Stop> {
    let hidden = |why: &str| {
        host.log(Level::Warn, &format!("remote: the flow {} of {}: {why}", ask.method, peer.name));
        say("E_UNAVAILABLE", format!("{} cannot be reached", peer.name))
    };
    peer.earn();
    let mut attempt = 1;
    loop {
        let Some(address) = peer.pick() else {
            return Err(say("E_UNAVAILABLE", format!("{} failed again and again; it gets a pause", peer.name)));
        };
        let why = match accept(running, peer, &address, ask, flows, host).await {
            Ok(accepted) => {
                address.worked();
                return accepted;
            }
            Err(Failed::Never(why)) => return Err(hidden(&why)),
            Err(Failed::NotSent(why) | Failed::Lost(why)) => why,
        };
        address.failed();
        let wait = pause(attempt);
        if attempt == ATTEMPTS || Instant::now() + wait >= ask.until || !peer.may_repeat() {
            return Err(hidden(&why));
        }
        sleep(wait).await;
        attempt += 1;
    }
}

/// One attempt. The inner error is an answer of the other side.
async fn accept(
    running: &Running,
    peer: &Peer,
    address: &Address,
    ask: &Ask<'_>,
    flows: usize,
    host: Host,
) -> Result<Result<Incoming, Stop>, Failed> {
    let response = request(running, peer, address, ask, FLOW, Some(flows)).await?;
    let status = response.status();
    let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok());
    let code = header(CODE).map(str::to_owned);
    let not_run = header(NOT_RUN).is_some();
    if status.is_success() && code.is_none() {
        return Ok(Ok(response.into_body()));
    }
    let body = http_body_util::Limited::new(response.into_body(), REFUSAL);
    let body = timeout_at(ask.until, body.collect()).await;
    let message = body.ok().and_then(Result::ok).map(|body| body.to_bytes()).unwrap_or_default();
    let message = String::from_utf8_lossy(&message).into_owned();
    match code {
        Some(_) if not_run && status.as_u16() == 503 => Err(Failed::NotSent(message)),
        Some(code) if status.as_u16() == 403 => {
            host.log(Level::Warn, &format!("remote: {} refused {}: {message}", peer.name, ask.method));
            Ok(Err(say(&code, format!("{} refused the call", peer.name))))
        }
        Some(code) => Ok(Err(say(&code, message))),
        None => Err(Failed::Lost(format!("{} answered {status}", peer.name))),
    }
}

/// Passes the items on at the pace of the reader: the next piece is read only
/// when the items before it have been taken. The first item has until `first`,
/// later the other side may be silent for `idle`. The time that the reader takes
/// does not count.
async fn pour(
    peer: &Peer,
    mut body: Incoming,
    first: Instant,
    idle: Duration,
    most: usize,
    out: &mut Out,
) -> Result<(), Stop> {
    let cut = || say("E_UNAVAILABLE", format!("the flow of {} was cut before its end", peer.name));
    let mut frames = Frames::default();
    let mut started = false;
    loop {
        while let Some(frame) = frames.next(most).map_err(|why| say("E_UNAVAILABLE", format!("{}: {why}", peer.name)))? {
            match frame {
                Frame::Item(json) => {
                    let json = std::str::from_utf8(&json).map_err(|_| cut())?;
                    out.send(format!("i{json}")).await.map_err(|_| Stop::Gone)?;
                    started = true;
                }
                Frame::End => return Ok(()),
                Frame::Error(text) => {
                    let text = String::from_utf8_lossy(&text);
                    let (kind, message) = text.split_once('\n').unwrap_or((&text, ""));
                    return Err(say(kind, message));
                }
            }
        }
        let until = if started { Instant::now() + idle } else { first };
        let piece = timeout_at(until, body.frame()).await.map_err(|_| {
            say("E_DEADLINE", format!("{} sent no item for too long", peer.name))
        })?;
        match piece {
            Some(Ok(piece)) => {
                if let Ok(data) = piece.into_data() {
                    frames.push(&data);
                }
            }
            Some(Err(_)) | None => return Err(cut()),
        }
    }
}
