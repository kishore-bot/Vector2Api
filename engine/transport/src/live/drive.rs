//! One open session: the client's frames go to the app, what the app sends goes
//! to the client, and the session ends for one of a few reasons.

use std::future::{Future, pending, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::StatusCode;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, timeout};
use v2_core::{Broken, Parts};
use v2_runtime::{Frame, SessionEvent, SessionLink, SessionRule};
use v2_security::KEEP;

use super::close::{self, End, code_of};
use super::wire::{Got, Wire};
use crate::Limits;

/// Checks in a row that could not be judged, before the session ends.
pub(crate) const UNJUDGED: u8 = 3;
/// A stop ends the handler this much before the listener cuts everything off.
const BEFORE_CUT: Duration = Duration::from_millis(200);
pub(crate) struct Driven {
    pub(crate) link: Arc<SessionLink>,
    pub(crate) rule: Arc<SessionRule>,
    /// The largest message of the client.
    pub(crate) max_message: usize,
    pub(crate) limits: Limits,
}

/// Runs until the session ends and the handler with it. `work` is the handler,
/// which is dropped, and so cancelled, when it outlives the session by more than
/// the drain time. `allowed` asks again whether the caller may go on.
pub(crate) async fn drive(
    mut wire: impl Wire,
    session: Driven,
    work: impl Future<Output = StatusCode>,
    allowed: impl FnMut() -> Result<(), StatusCode>,
    stop: impl Future<Output = ()>,
) {
    let mut work = pin!(work);
    let (end, finished) = run(&mut wire, &session, work.as_mut(), allowed, stop).await;
    // `async for` ends and `send` fails from here on.
    session.link.end();
    let grace = match end {
        End::Stop => session.limits.drain.saturating_sub(BEFORE_CUT),
        _ => session.limits.drain,
    };
    let most = session.limits.write_timeout.min(close::PATIENCE);
    let closing = timeout(most, wire.close(end));
    if finished {
        let _ = closing.await;
    } else {
        let _ = tokio::join!(closing, timeout(grace, work));
    }
}

/// The reason of the end, and whether the handler has ended.
async fn run(
    wire: &mut impl Wire,
    session: &Driven,
    mut work: Pin<&mut impl Future<Output = StatusCode>>,
    mut allowed: impl FnMut() -> Result<(), StatusCode>,
    stop: impl Future<Output = ()>,
) -> (End, bool) {
    let Driven { link, rule, limits, .. } = session;
    let mut stop = pin!(stop);
    // Zero turns the idle limit off, and with it the ping.
    let half_idle = limits.idle_timeout / 2;
    let mut heartbeat = (!limits.idle_timeout.is_zero())
        .then(|| every(half_idle.max(Duration::from_millis(1))));
    let mut recheck = every(KEEP);
    let (mut ping, mut awaiting_pong, mut stalled, mut unjudged) = (0u64, false, false, 0);
    let mut flow: Option<Parts> = None;
    let end = loop {
        // While a message waits, the socket is not read, so no pong can come.
        let reads = link.wants_input();
        stalled |= !reads;
        tokio::select! {
            got = wire.next(), if reads => {
                let (body, text) = match got {
                    Got::Message { body, text } => (body, text),
                    Got::Pong(bytes) => {
                        awaiting_pong &= bytes.as_ref() != ping.to_be_bytes();
                        continue;
                    }
                    Got::Ping => match timeout(limits.write_timeout, wire.flush()).await {
                        Ok(Ok(())) => continue,
                        _ => break End::Drop,
                    },
                    Got::Closed => break End::Peer,
                    Got::Wrong(code) => break End::code(code),
                    Got::Gone => break End::Drop,
                };
                if body.len() > session.max_message {
                    break End::code(close::TOO_BIG);
                }
                match rule.read(body, text) {
                    Ok(message) => link.deliver(message),
                    Err(reason) => break End::Code(close::INVALID, reason),
                }
            }
            event = poll_fn(|cx| link.poll_event(cx)) => match event {
                SessionEvent::Send(frame) => {
                    if let Err(end) = write(wire, limits, frame).await {
                        break end;
                    }
                }
                SessionEvent::Follow(parts) => flow = Some(parts),
                SessionEvent::Close(code) => break End::code(code),
                SessionEvent::Taken => {}
            },
            part = next_of(&mut flow), if flow.is_some() => match part {
                Some(Ok(block)) => {
                    if let Err(end) = write_lines(wire, limits, &block).await {
                        break end;
                    }
                }
                Some(Err(Broken)) => break End::code(close::FAILED),
                None => flow = None,
            },
            status = work.as_mut() => {
                // What the handler sent goes out before the close.
                while let Some(frame) = link.pop() {
                    if let Err(end) = write(wire, limits, frame).await {
                        return (end, true);
                    }
                }
                let code = link.asked_code().unwrap_or_else(|| code_of(status));
                return (End::code(code), true);
            }
            () = tick(&mut heartbeat) => {
                if awaiting_pong && !stalled {
                    break End::code(close::AWAY);
                }
                stalled = false;
                ping = ping.wrapping_add(1);
                let payload = Bytes::copy_from_slice(&ping.to_be_bytes());
                match timeout(limits.write_timeout, wire.ping(payload)).await {
                    Ok(Ok(pong)) => awaiting_pong = pong,
                    _ => break End::Drop,
                }
            }
            _ = recheck.tick() => match allowed() {
                Ok(()) => unjudged = 0,
                Err(StatusCode::SERVICE_UNAVAILABLE) => {
                    unjudged += 1;
                    if unjudged == UNJUDGED {
                        break End::code(close::OVERLOADED);
                    }
                }
                Err(status) => break End::code(code_of(status)),
            },
            () = &mut stop => break End::Stop,
        }
    };
    (end, false)
}

fn every(period: Duration) -> Interval {
    let mut interval = interval_at(Instant::now() + period, period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

async fn tick(interval: &mut Option<Interval>) {
    match interval {
        Some(interval) => drop(interval.tick().await),
        None => pending().await,
    }
}

async fn next_of(flow: &mut Option<Parts>) -> Option<Result<Bytes, Broken>> {
    match flow {
        Some(flow) => flow.next().await,
        None => pending().await,
    }
}

/// A client that does not take a message in time ends the session.
async fn write(wire: &mut impl Wire, limits: &Limits, frame: Frame) -> Result<(), End> {
    match timeout(limits.write_timeout, wire.send(frame)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(End::Drop),
        Err(_) => Err(End::code(close::OVERLOADED)),
    }
}

/// A flow gives one JSON value per line: each one is a message.
async fn write_lines(wire: &mut impl Wire, limits: &Limits, block: &Bytes) -> Result<(), End> {
    for line in block.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        write(wire, limits, Frame::Text(block.slice_ref(line))).await?;
    }
    Ok(())
}
