//! A stream from opening to its end. `open` sends the request and keeps the body.
//! `advance` reads the body one piece at a time, under the stream's own deadline.
//! The end of the stream settles the books; any failure charges what was reserved.

use std::collections::VecDeque;
use std::sync::Arc;

use tokio::time::{Instant, timeout, timeout_at};
use v2_client::Client;
use v2_sdk::Error;

use crate::cells::Asker;
use crate::error::{deadline, unavailable};
use crate::plan::Call;
use crate::prepare::Prepared;
use crate::profile::Profile;
use crate::provider::Usage;
use crate::provider::Reply;
use crate::provider::Event;
use crate::provider::build_chat;
use crate::provider::sse::Lines;
use crate::provider::stream::Parser;
use crate::quota::Seat;
use crate::redact::{Redaction, Restorer};
use crate::send::open as send_open;
use crate::streams::Streams;
use crate::upstream::Probe;

/// One open stream: its body, its parser, its books and what it has said so far.
pub(crate) struct Open {
    body: v2_client::Body,
    parser: Parser,
    lines: Lines,
    queue: VecDeque<Event>,
    profile: Arc<Profile>,
    redaction: Option<Redaction>,
    restorer: Restorer,
    text: String,
    calls: Vec<Call>,
    usage: Usage,
    stop: Option<String>,
    ended: bool,
    deadline: Instant,
    probe: Option<Probe>,
    seat: Option<Seat>,
}

/// What one `next` gives: a piece of text, or the end with the whole answer.
pub(crate) enum Step {
    Piece(String),
    End(Reply),
}

/// Opens a stream and stores it. Returns its number.
pub(crate) async fn open(client: &Client, streams: &Arc<Streams>, prepared: Prepared, owner: Option<Asker>) -> Result<u64, Error> {
    let Prepared { profile, plan, max_output, redaction, probe, seat, .. } = prepared;
    let route = &profile.chat;
    let built = match build_chat(route, &plan, max_output, true) {
        Ok(built) => built,
        Err(error) => {
            probe.release();
            seat.release();
            return Err(error);
        }
    };
    let response = match timeout(profile.timeout, send_open(client, route, &built, profile.retries)).await {
        Err(_) => {
            probe.failure();
            drop(seat);
            return Err(deadline());
        }
        Ok(Err(failure)) => return Err(failure.end(probe, seat)),
        Ok(Ok(response)) => response,
    };
    let open = Open {
        body: response.into_body(),
        parser: Parser::new(route.kind),
        lines: Lines::default(),
        queue: VecDeque::new(),
        redaction,
        restorer: Restorer::default(),
        text: String::new(),
        calls: Vec::new(),
        usage: Usage::default(),
        stop: None,
        ended: false,
        deadline: Instant::now() + profile.timeout,
        profile,
        probe: Some(probe),
        seat: Some(seat),
    };
    let id = streams.insert(owner, open)?;
    crate::streams::watch(Arc::clone(streams), id);
    Ok(id)
}

/// Reads the next piece of a stream, or its end. The state goes back to the table after a piece.
pub(crate) async fn next(streams: &Arc<Streams>, id: u64, owner: Option<&Asker>) -> Result<Step, Error> {
    let mut open = streams.take(id, owner)?;
    match advance(&mut open).await {
        Ok(Step::Piece(text)) => {
            streams.put_back(id, open);
            Ok(Step::Piece(text))
        }
        Ok(end @ Step::End(_)) => {
            streams.remove(id);
            Ok(end)
        }
        Err(error) => {
            streams.remove(id);
            Err(error)
        }
    }
}

/// Reads until a piece of text comes, or the stream has ended and its books are settled.
async fn advance(open: &mut Open) -> Result<Step, Error> {
    loop {
        if open.ended {
            return finish(open);
        }
        while let Some(event) = open.queue.pop_front() {
            match event {
                Event::Text(text) => {
                    let piece = match &open.redaction {
                        Some(redaction) => open.restorer.push(redaction, &text),
                        None => text,
                    };
                    if !piece.is_empty() {
                        open.text.push_str(&piece);
                        return Ok(Step::Piece(piece));
                    }
                }
                Event::Call(call) => open.calls.push(call),
                Event::Usage(usage) => open.usage = usage,
                Event::Stop(reason) => open.stop = Some(reason),
            }
        }
        if open.parser.complete() {
            if open.stop.is_none() {
                return Err(fail(open, unavailable()));
            }
            open.ended = true;
            let tail = match &open.redaction {
                Some(redaction) => open.restorer.end(redaction),
                None => String::new(),
            };
            if !tail.is_empty() {
                open.text.push_str(&tail);
                return Ok(Step::Piece(tail));
            }
            continue;
        }
        let chunk = match timeout_at(open.deadline, open.body.next_piece()).await {
            Err(_) => return Err(fail(open, deadline())),
            Ok(Err(_)) => return Err(fail(open, unavailable())),
            Ok(Ok(None)) => return Err(fail(open, unavailable())),
            Ok(Ok(Some(bytes))) => bytes,
        };
        let payloads = match open.lines.feed(&chunk) {
            Ok(payloads) => payloads,
            Err(error) => return Err(fail(open, error)),
        };
        for payload in payloads {
            let mut events = Vec::new();
            if let Err(error) = open.parser.feed(&payload, &mut events) {
                return Err(fail(open, error));
            }
            open.queue.extend(events);
            if open.parser.complete() {
                break;
            }
        }
    }
}

/// The end of the stream: the books are settled with the real usage, and the whole answer is given.
fn finish(open: &mut Open) -> Result<Step, Error> {
    let route = &open.profile.chat;
    let usage = open.usage;
    let tokens = usage.input.saturating_add(usage.output);
    let cost = usage.cost(route);
    let within = usage.input <= route.max_input;
    let probe = open.probe.take();
    let seat = open.seat.take();
    match (probe, seat) {
        (Some(probe), Some(seat)) if within => {
            probe.success();
            seat.settle(tokens, cost);
        }
        (probe, seat) => {
            if let Some(probe) = probe {
                probe.failure();
            }
            if let Some(seat) = seat {
                seat.settle(tokens, cost);
            }
            return Err(unavailable());
        }
    }
    let calls = std::mem::take(&mut open.calls);
    let stop = open.stop.take().unwrap_or_default();
    Ok(Step::End(Reply { text: std::mem::take(&mut open.text), calls, usage, stop }))
}

/// A broken stream: the breaker counts it, and the reservation is charged as reserved.
fn fail(open: &mut Open, error: Error) -> Error {
    if let Some(probe) = open.probe.take() {
        probe.failure();
    }
    drop(open.seat.take());
    error
}
