//! One open session: the client's frames go to the app, what the app sends goes
//! to the client, and the session ends for one of a few reasons.

use std::future::{Future, pending, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WireError, Message, Utf8Bytes};
use v2_core::{Broken, Parts};
use v2_runtime::{Frame, SessionEvent, SessionLink, SessionRule};
use v2_security::KEEP;

use super::close::{self, End, code_of};
use crate::Limits;

/// Checks in a row that could not be judged, before the session ends.
const UNJUDGED: u8 = 3;
/// A stop ends the handler this much before the listener cuts everything off.
const BEFORE_CUT: Duration = Duration::from_millis(200);
/// Room of the frame layer above what waits in the link: a flow may give a
/// larger block than the app may send.
const FRAME_ROOM: usize = 128 * 1024;

pub(super) struct Driven {
    pub link: Arc<SessionLink>,
    pub rule: Arc<SessionRule>,
    /// The largest message of the client.
    pub max_message: usize,
    /// The most bytes that wait for the client.
    pub send_bytes: usize,
    pub limits: Limits,
}

/// Runs until the session ends and the handler with it. `work` is the handler,
/// which is dropped, and so cancelled, when it outlives the session by more than
/// the drain time. `allowed` asks again whether the caller may go on.
pub(super) async fn drive<T>(
    io: T,
    session: Driven,
    work: impl Future<Output = StatusCode>,
    allowed: impl FnMut() -> Result<(), StatusCode>,
    stop: impl Future<Output = ()>,
) where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let max = session.max_message;
    let config = WebSocketConfig::default()
        .read_buffer_size(4 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(session.send_bytes.max(FRAME_ROOM).saturating_add(256))
        .max_frame_size(Some(max.max(125)))
        .max_message_size(Some(max))
        .accept_unmasked_frames(false);
    let mut wire = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
    let mut work = pin!(work);
    let (end, finished) = run(&mut wire, &session, work.as_mut(), allowed, stop).await;
    // `async for` ends and `send` fails from here on.
    session.link.end();
    let grace = match end {
        End::Stop => session.limits.drain.saturating_sub(BEFORE_CUT),
        _ => session.limits.drain,
    };
    let closing = close::close(&mut wire, end, session.limits.write_timeout);
    if finished {
        closing.await;
    } else {
        let _ = tokio::join!(closing, timeout(grace, work));
    }
}

/// The reason of the end, and whether the handler has ended.
async fn run<T>(
    wire: &mut WebSocketStream<T>,
    session: &Driven,
    mut work: Pin<&mut impl Future<Output = StatusCode>>,
    mut allowed: impl FnMut() -> Result<(), StatusCode>,
    stop: impl Future<Output = ()>,
) -> (End, bool)
where
    T: AsyncRead + AsyncWrite + Unpin,
{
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
            incoming = wire.next(), if reads => {
                let (body, text) = match incoming {
                    Some(Ok(Message::Text(text))) => (Bytes::from(text), true),
                    Some(Ok(Message::Binary(body))) => (body, false),
                    Some(Ok(Message::Pong(bytes))) => {
                        awaiting_pong &= bytes.as_ref() != ping.to_be_bytes();
                        continue;
                    }
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queues the matching pong.
                        match timeout(limits.write_timeout, wire.flush()).await {
                            Ok(Ok(())) => continue,
                            _ => break End::Drop,
                        }
                    }
                    Some(Ok(Message::Close(_))) => break End::Peer,
                    Some(Err(WireError::Utf8(_))) => break End::code(close::INVALID),
                    Some(Err(WireError::Capacity(_))) => break End::code(close::TOO_BIG),
                    Some(Ok(Message::Frame(_)) | Err(WireError::Protocol(_))) => {
                        break End::code(close::PROTOCOL);
                    }
                    Some(Err(_)) | None => break End::Drop,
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
                let message = Message::Ping(Bytes::copy_from_slice(&ping.to_be_bytes()));
                if !matches!(timeout(limits.write_timeout, wire.send(message)).await, Ok(Ok(()))) {
                    break End::Drop;
                }
                awaiting_pong = true;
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
async fn write<T>(wire: &mut WebSocketStream<T>, limits: &Limits, frame: Frame) -> Result<(), End>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let message = match frame {
        Frame::Text(body) => {
            Message::Text(Utf8Bytes::try_from(body).map_err(|_| End::code(close::FAILED))?)
        }
        Frame::Binary(body) => Message::Binary(body),
    };
    match timeout(limits.write_timeout, wire.send(message)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(End::Drop),
        Err(_) => Err(End::code(close::OVERLOADED)),
    }
}

/// A flow gives one JSON value per line: each one is a message.
async fn write_lines<T>(wire: &mut WebSocketStream<T>, limits: &Limits, block: &Bytes) -> Result<(), End>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    for line in block.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        write(wire, limits, Frame::Text(block.slice_ref(line))).await?;
    }
    Ok(())
}
