//! A session over a pipe in memory: frames, close codes and what a client that
//! leaves does to the handler.

use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::StatusCode;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use v2_runtime::{Frame, SessionInput, SessionLimits, SessionLink, SessionRule};
use v2_security::Origins;

use super::wire::socket;
use crate::Limits;
use crate::live::{Driven, code_of, drive as run};

async fn drive(
    io: DuplexStream,
    session: Driven,
    work: impl Future<Output = StatusCode>,
    allowed: impl FnMut() -> Result<(), StatusCode>,
    stop: impl Future<Output = ()>,
) {
    let wire = socket(io, session.max_message, 1024).await;
    run(wire, session, work, allowed, stop).await;
}

fn link() -> Arc<SessionLink> {
    SessionLink::new(SessionLimits { send_messages: 8, send_bytes: 1024 })
}

fn session(link: &Arc<SessionLink>, limits: Limits) -> Driven {
    let rule = SessionRule { input: SessionInput::Bytes, origins: Arc::new(Origins::new(&[])), protocols: Vec::new() };
    Driven {
        link: link.clone(),
        rule: Arc::new(rule),
        max_message: limits.max_body_bytes,
        limits,
    }
}

fn short() -> Limits {
    Limits {
        write_timeout: Duration::from_millis(40),
        drain: Duration::from_millis(40),
        ..Limits::default()
    }
}

/// A session whose handler never ends.
fn start(limits: Limits) -> (DuplexStream, JoinHandle<()>) {
    let (server, client) = tokio::io::duplex(4096);
    let session = session(&link(), limits);
    let task = tokio::spawn(drive(server, session, pending(), || Ok(()), pending()));
    (client, task)
}

async fn done(task: JoinHandle<()>) {
    timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
}

/// The close frame without a reason that the server sends.
async fn closing_code(client: &mut DuplexStream) -> u16 {
    let mut frame = [0; 4];
    timeout(Duration::from_secs(1), client.read_exact(&mut frame)).await.unwrap().unwrap();
    assert_eq!(&frame[..2], &[0x88, 2]);
    u16::from_be_bytes([frame[2], frame[3]])
}

#[test]
fn answers_become_close_codes() {
    for (status, code) in [(200, 1000), (403, 4403), (404, 4404), (422, 4400), (500, 1011), (503, 4503)] {
        assert_eq!(code_of(StatusCode::from_u16(status).unwrap()), code);
    }
}

#[tokio::test]
async fn oversized_message_returns_1009() {
    let limits = Limits { max_body_bytes: 4, ..short() };
    let (client, task) = start(limits);
    let mut wire = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    wire.send(Message::binary("longer")).await.unwrap();
    let reply = timeout(Duration::from_secs(1), wire.next()).await.unwrap().unwrap().unwrap();
    assert!(matches!(reply, Message::Close(Some(frame)) if u16::from(frame.code) == 1009));
    drop(wire);
    done(task).await;
}

#[tokio::test]
async fn malformed_frames_return_the_rfc_close_codes() {
    let cases: &[(&[u8], u16)] = &[
        // Client text frame without a mask.
        (b"\x81\x01x", 1002),
        // Masked text frame whose sole unmasked byte is 0xff.
        (b"\x81\x81\x01\x02\x03\x04\xfe", 1007),
        // A new text message begins before the prior fragment finishes.
        (b"\x01\x80\x01\x02\x03\x04\x81\x80\x01\x02\x03\x04", 1002),
    ];
    for &(frame, code) in cases {
        let (mut client, task) = start(short());
        client.write_all(frame).await.unwrap();
        assert_eq!(closing_code(&mut client).await, code);
        drop(client);
        done(task).await;
    }
}

#[tokio::test]
async fn seeded_frame_variations_close_cleanly() {
    // There are no negotiated extensions, so setting any reserved bit must
    // fail regardless of the masking key and payload bytes.
    let mut seed = 38_u32;
    for sequence in 0..128 {
        let length = sequence % 64;
        let mut frame = vec![0x81 | (0x10 << (sequence % 3)), 0x80 | length as u8];
        frame.extend((0..length + 4).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        }));
        let (mut client, task) = start(short());
        client.write_all(&frame).await.unwrap();
        assert_eq!(closing_code(&mut client).await, 1002);
        drop(client);
        done(task).await;
    }
}

#[tokio::test]
async fn a_client_that_leaves_cancels_the_handler_after_the_drain_time() {
    let (server, client) = tokio::io::duplex(4096);
    let (cancelled, seen) = tokio::sync::oneshot::channel::<()>();
    let link = link();
    let work = async move {
        let _cleanup_on_drop = cancelled;
        pending().await
    };
    let task = tokio::spawn(drive(server, session(&link, short()), work, || Ok(()), pending()));
    drop(client);
    assert!(timeout(Duration::from_secs(1), seen).await.unwrap().is_err());
    assert!(link.is_closed());
    done(task).await;
}

#[tokio::test]
async fn missing_pong_closes_an_idle_socket() {
    let limits = Limits { idle_timeout: Duration::from_millis(40), ..short() };
    let (mut client, task) = start(limits);
    done(task).await;
    let mut frames = Vec::new();
    client.read_to_end(&mut frames).await.unwrap();
    let mut expected = vec![0x89, 8]; // Ping with sequence 1.
    expected.extend_from_slice(&1u64.to_be_bytes());
    expected.extend_from_slice(&[0x88, 2]); // Close with Going Away (1001).
    expected.extend_from_slice(&1001u16.to_be_bytes());
    assert_eq!(frames, expected);
}

#[tokio::test]
async fn what_the_handler_sent_goes_out_before_its_close() {
    let (server, mut client) = tokio::io::duplex(4096);
    let link = link();
    let sent = link.send(Frame::Text(Bytes::from_static(b"a")));
    assert_eq!(sent, v2_runtime::Sent::Queued);
    link.close(4000);
    let task = tokio::spawn(drive(server, session(&link, short()), async { StatusCode::OK }, || Ok(()), pending()));
    let mut frame = [0; 3];
    client.read_exact(&mut frame).await.unwrap();
    assert_eq!(&frame, b"\x81\x01a");
    assert_eq!(closing_code(&mut client).await, 4000);
    drop(client);
    done(task).await;
}

#[tokio::test]
async fn a_stop_closes_with_1001() {
    let (server, mut client) = tokio::io::duplex(4096);
    let task = tokio::spawn(drive(server, session(&link(), short()), pending(), || Ok(()), async {}));
    assert_eq!(closing_code(&mut client).await, 1001);
    drop(client);
    done(task).await;
}

#[tokio::test(start_paused = true)]
async fn rights_that_end_close_with_4401() {
    let (server, mut client) = tokio::io::duplex(4096);
    let limits = Limits { idle_timeout: Duration::ZERO, ..short() };
    let allowed = || Err(StatusCode::UNAUTHORIZED);
    let task = tokio::spawn(drive(server, session(&link(), limits), pending(), allowed, pending()));
    let mut frame = [0; 4];
    client.read_exact(&mut frame).await.unwrap();
    assert_eq!(u16::from_be_bytes([frame[2], frame[3]]), 4401);
    drop(client);
    done(task).await;
}
