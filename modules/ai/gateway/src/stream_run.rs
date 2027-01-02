//! A stream from opening to its end. `open` sends the request and keeps the body.
//! `pour` reads the body and sends each piece of text into the flow, under the
//! stream's own deadline. The end of the stream settles the books; any failure,
//! and a reader that leaves (which drops the work), charges what was reserved.

use std::sync::Arc;

use tokio::time::{Instant, timeout, timeout_at};
use v2_client::Client;
use v2_sdk::{Error, Out};

use crate::error::{deadline, unavailable};
use crate::prepare::Prepared;
use crate::profile::Profile;
use crate::wire::{Cost, Reported};
use crate::provider::{Usage, build_chat};
use crate::provider::sse::Lines;
use crate::provider::stream::Parser;
use crate::quota::Seat;
use crate::send::open as send_open;
use crate::speech::Speech;
use crate::streams::IDLE;
use crate::upstream::Probe;

/// One open stream: its body, its parser and its books.
pub(crate) struct Open {
    body: v2_client::Body,
    parser: Parser,
    lines: Lines,
    speech: Speech,
    profile: Arc<Profile>,
    deadline: Instant,
    probe: Option<Probe>,
    seat: Option<Seat>,
    unreported: Usage,
}

/// What the provider gives next: a piece of text, or its end.
enum Step {
    Piece(String),
    /// The text that was held back, which may be empty.
    End(String),
}

/// Sends the request of a stream.
pub(crate) async fn open(client: &Client, prepared: Prepared) -> Result<Open, Error> {
    let Prepared { profile, plan, max_output, redaction, probe, seat, unreported, .. } = prepared;
    let route = &profile.chat;
    let built = match build_chat(&route.endpoint(), &plan, max_output, true) {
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
    Ok(Open {
        body: response.into_body(),
        parser: Parser::new(route.kind),
        lines: Lines::default(),
        speech: Speech::new(redaction),
        deadline: Instant::now() + profile.timeout,
        profile,
        probe: Some(probe),
        seat: Some(seat),
        unreported,
    })
}

/// Sends the whole stream into its flow. A reader that is behind stops the
/// reading of the provider, and one that stays away for [`IDLE`] ends it.
pub(crate) async fn pour(mut open: Open, mut out: Out) -> Result<(), Error> {
    loop {
        match advance(&mut open).await? {
            Step::Piece(text) => give(&mut out, text).await?,
            Step::End(tail) => {
                // The books first: a reader that leaves now has had its answer.
                let settled = finish(&mut open);
                if !tail.is_empty() {
                    give(&mut out, tail).await?;
                }
                return settled;
            }
        }
    }
}

async fn give(out: &mut Out, text: String) -> Result<(), Error> {
    timeout(IDLE, out.send(text)).await.map_err(|_| deadline())?
}

/// Reads until a piece of text comes, or the provider has ended.
async fn advance(open: &mut Open) -> Result<Step, Error> {
    loop {
        if let Some(piece) = open.speech.next() {
            return Ok(Step::Piece(piece));
        }
        if open.parser.complete() {
            if open.speech.stop.is_none() {
                return Err(fail(open, unavailable()));
            }
            return Ok(Step::End(open.speech.tail()));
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
            open.speech.queue.extend(events);
            if open.parser.complete() {
                break;
            }
        }
    }
}

/// The end of the stream: the books are settled with the real usage.
fn finish(open: &mut Open) -> Result<(), Error> {
    let route = &open.profile.chat;
    let usage = open.speech.usage.or(open.unreported);
    let tokens = usage.input.saturating_add(usage.output);
    let cost = usage.cost(route);
    let within = usage.input <= route.max_input;
    match (open.probe.take(), open.seat.take()) {
        (Some(probe), Some(seat)) if within => {
            probe.success();
            seat.settle(tokens, cost);
            Ok(())
        }
        (probe, seat) => {
            if let Some(probe) = probe {
                probe.failure();
            }
            if let Some(seat) = seat {
                seat.settle(tokens, cost);
            }
            Err(unavailable())
        }
    }
}

/// A broken stream: the breaker counts it, and the reservation is charged as reserved.
fn fail(open: &mut Open, error: Error) -> Error {
    if let Some(probe) = open.probe.take() {
        probe.failure();
    }
    drop(open.seat.take());
    error
}
