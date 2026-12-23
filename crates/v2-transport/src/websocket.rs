//! Bounded RFC 6455 sessions over the authenticated HTTP upgrade.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use futures_util::{FutureExt, SinkExt, StreamExt};
use http::header::{
    CONNECTION, CONTENT_LENGTH, HOST, ORIGIN, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_VERSION, TRANSFER_ENCODING, UPGRADE,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Version};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{
    Error as WireError, Message,
    protocol::{CloseFrame, Role, WebSocketConfig},
};

use crate::Limits;
use crate::session::{SessionReply, frame};

/// Checks the opening handshake and returns the response for an admitted upgrade.
pub(crate) fn handshake(
    request: &Request<()>,
    allowed_origins: &[String],
) -> Result<Response<()>, StatusCode> {
    let headers = request.headers();
    let bad = StatusCode::BAD_REQUEST;
    if request.method() != Method::GET
        || request.version() != Version::HTTP_11
        || one_header(headers, HOST).is_none_or(HeaderValue::is_empty)
        || !has_token(headers, CONNECTION, "upgrade")
        || !has_token(headers, UPGRADE, "websocket")
        || headers.contains_key(TRANSFER_ENCODING)
        || (headers.contains_key(CONTENT_LENGTH)
            && one_header(headers, CONTENT_LENGTH).is_none_or(|value| value != "0"))
    {
        return Err(bad);
    }
    if !origin_allowed(headers, allowed_origins) {
        return Err(StatusCode::FORBIDDEN);
    }
    if one_header(headers, SEC_WEBSOCKET_VERSION).is_none_or(|value| value != "13") {
        return Err(StatusCode::UPGRADE_REQUIRED);
    }
    let key = one_header(headers, SEC_WEBSOCKET_KEY).ok_or(bad)?;
    if key.as_bytes().len() != 24
        || STANDARD.decode_slice(key.as_bytes(), &mut [0; 18]).ok() != Some(16)
    {
        return Err(bad);
    }
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_ACCEPT, derive_accept_key(key.as_bytes()))
        .body(())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// A browser sends one Origin, and it must be listed exactly. Other clients
/// send none.
pub(crate) fn origin_allowed(headers: &HeaderMap, allowed_origins: &[String]) -> bool {
    if !headers.contains_key(ORIGIN) {
        return true;
    }
    one_header(headers, ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| allowed_origins.iter().any(|allowed| allowed == origin))
}

fn one_header(headers: &HeaderMap, name: HeaderName) -> Option<&HeaderValue> {
    let mut values = headers.get_all(name).into_iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn has_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

/// Runs an admitted socket with one active call and at most one waiting message.
pub(crate) async fn run<T, F, Fut>(io: T, limits: &Limits, mut receive: F)
where
    T: AsyncRead + AsyncWrite + Unpin,
    F: FnMut(Bytes) -> Fut,
    Fut: Future<Output = SessionReply>,
{
    let max_payload = limits.max_body_bytes;
    let max_record = max_payload.saturating_add(2);
    let config = WebSocketConfig::default()
        .read_buffer_size(4 * 1024)
        .write_buffer_size(0)
        // Frame header and space for an automatic control reply.
        .max_write_buffer_size(max_record.saturating_add(256))
        .max_frame_size(Some(max_payload.max(125)))
        .max_message_size(Some(max_payload))
        .accept_unmasked_frames(false);
    let mut wire = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
    let half_idle = (limits.idle_timeout / 2).max(Duration::from_millis(1));
    let mut heartbeat = interval_at(Instant::now() + half_idle, half_idle);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut ping = 0u64;
    let mut awaiting_pong = false;
    let mut call = None;
    let mut stream: Option<SessionReply> = None;
    let mut queued = None;

    let close = loop {
        if call.is_none()
            && stream.is_none()
            && let Some(body) = queued.take()
        {
            call = Some(Box::pin(receive(body)));
        }
        tokio::select! {
            incoming = wire.next() => {
                let body = match incoming {
                    Some(Ok(Message::Text(text))) => text.into(),
                    Some(Ok(Message::Binary(body))) => body,
                    Some(Ok(Message::Pong(bytes))) => {
                        if bytes.as_ref() == ping.to_be_bytes() {
                            awaiting_pong = false;
                        }
                        continue;
                    }
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queues the RFC-required matching Pong.
                        if !matches!(timeout(limits.write_timeout, wire.flush()).await, Ok(Ok(()))) {
                            break End::Drop;
                        }
                        continue;
                    }
                    Some(Ok(Message::Close(_))) => break End::Peer,
                    Some(Err(WireError::Utf8(_))) => break End::Code(CloseCode::Invalid),
                    Some(Err(WireError::Capacity(_))) => break End::Code(CloseCode::Size),
                    Some(Ok(Message::Frame(_)) | Err(WireError::Protocol(_))) => {
                        break End::Code(CloseCode::Protocol);
                    }
                    Some(Err(_)) | None => break End::Drop,
                };
                if body.len() > max_payload {
                    break End::Code(CloseCode::Size);
                }
                if queued.replace(body).is_some() {
                    break End::Code(CloseCode::Again);
                }
            }
            _ = heartbeat.tick() => {
                if awaiting_pong {
                    break End::Code(CloseCode::Away);
                }
                ping = ping.wrapping_add(1);
                let msg = Message::Ping(Bytes::copy_from_slice(&ping.to_be_bytes()));
                if !matches!(timeout(limits.write_timeout, wire.send(msg)).await, Ok(Ok(()))) {
                    break End::Drop;
                }
                awaiting_pong = true;
            }
            reply = async {
                call.as_mut().expect("active call").as_mut().await
            }, if call.is_some() => {
                call = None;
                let mut reply = reply;
                if reply.parts.is_none() || !reply.body.is_empty() {
                    let body = std::mem::take(&mut reply.body);
                    if let Err(end) = write_record(&mut wire, limits, reply.status.as_u16(), body).await {
                        break end;
                    }
                }
                if reply.parts.is_some() {
                    stream = Some(reply);
                } else {
                    reply.complete();
                }
            }
            part = async {
                let parts = stream.as_mut().and_then(|reply| reply.parts.as_mut()).expect("active stream");
                AssertUnwindSafe(parts.next()).catch_unwind().await
            }, if stream.is_some() => {
                match part {
                    Ok(Some(Ok(body))) => {
                        let status = stream.as_ref().expect("active stream").status.as_u16();
                        if let Err(end) = write_record(&mut wire, limits, status, body).await {
                            break end;
                        }
                    }
                    Ok(None) => {
                        if let Err(end) = write_record(&mut wire, limits, 0, Bytes::new()).await {
                            break end;
                        }
                        stream.take().expect("active stream").complete();
                    }
                    Ok(Some(Err(_))) | Err(_) => break End::Code(CloseCode::Error),
                }
            }
        }
    };
    // Release application work before waiting for the peer's close handshake.
    drop(call);
    drop(stream);
    let close_timeout = limits.write_timeout.min(Duration::from_secs(2));
    let _ = timeout(close_timeout, async {
        match close {
            End::Code(code) => {
                let close = Message::Close(Some(CloseFrame {
                    code,
                    reason: Default::default(),
                }));
                if wire.send(close).await.is_ok() {
                    while let Some(Ok(message)) = wire.next().await {
                        if message.is_close() {
                            let _ = wire.flush().await;
                            break;
                        }
                    }
                }
            }
            End::Peer => {
                let _ = wire.flush().await;
            }
            End::Drop => {}
        }
    })
    .await;
}

enum End {
    Code(CloseCode),
    Peer,
    Drop,
}

async fn write_record<T>(
    wire: &mut WebSocketStream<T>,
    limits: &Limits,
    status: u16,
    body: Bytes,
) -> Result<(), End>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    if body.len() > limits.max_body_bytes {
        return Err(End::Code(CloseCode::Size));
    }
    let payload = frame(status, body);
    match timeout(limits.write_timeout, wire.send(Message::Binary(payload))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(End::Drop),
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use super::*;

    fn opening() -> Request<()> {
        Request::builder()
            .uri("/socket")
            .header(HOST, "example.test")
            .header(CONNECTION, "keep-alive")
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
            .body(())
            .unwrap()
    }

    #[test]
    fn handshake_matches_rfc_and_checks_browser_origin() {
        let allowed = ["https://example.test".to_owned()];
        let mut request = opening();
        let answer = handshake(&request, &allowed).unwrap();
        assert_eq!(answer.status(), StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(
            answer.headers()[SEC_WEBSOCKET_ACCEPT],
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );

        request.headers_mut().insert(
            ORIGIN,
            HeaderValue::from_static("https://example.test.evil"),
        );
        assert_eq!(
            handshake(&request, &allowed).unwrap_err(),
            StatusCode::FORBIDDEN
        );
        request
            .headers_mut()
            .insert(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert!(handshake(&request, &allowed).is_ok());
        request
            .headers_mut()
            .append(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert_eq!(
            handshake(&request, &allowed).unwrap_err(),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn only_a_listed_origin_or_none_is_allowed() {
        let allowed = ["https://example.test".to_owned()];
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, &allowed));
        assert!(origin_allowed(&headers, &[]));
        headers.insert(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert!(origin_allowed(&headers, &allowed));
        assert!(!origin_allowed(&headers, &[]));
        headers.insert(ORIGIN, HeaderValue::from_static("null"));
        assert!(!origin_allowed(&headers, &allowed));
        headers.insert(ORIGIN, HeaderValue::from_static("https://example.test"));
        headers.append(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert!(!origin_allowed(&headers, &allowed));
    }

    #[test]
    fn handshake_denies_bad_or_duplicate_nonce_and_negotiates_version() {
        let mut request = opening();
        request.headers_mut().append(
            SEC_WEBSOCKET_KEY,
            HeaderValue::from_static("dGhlIHNhbXBsZSBub25jZQ=="),
        );
        assert_eq!(
            handshake(&request, &[]).unwrap_err(),
            StatusCode::BAD_REQUEST
        );
        request.headers_mut().insert(
            SEC_WEBSOCKET_KEY,
            HeaderValue::from_static("AAAAAAAAAAAAAAAAAAAAAA+A"),
        );
        assert_eq!(
            handshake(&request, &[]).unwrap_err(),
            StatusCode::BAD_REQUEST
        );
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("12"));
        assert_eq!(
            handshake(&request, &[]).unwrap_err(),
            StatusCode::UPGRADE_REQUIRED
        );
    }

    #[tokio::test]
    async fn oversized_message_returns_1009_without_invoking_handler() {
        let (server, client) = tokio::io::duplex(4096);
        let limits = Limits {
            max_body_bytes: 4,
            ..Limits::default()
        };
        let task = tokio::spawn(async move {
            run(server, &limits, |_| -> std::future::Pending<SessionReply> {
                panic!("oversized message reached handler");
            })
            .await;
        });
        let mut wire = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        wire.send(Message::text("longer")).await.unwrap();
        let reply = timeout(Duration::from_secs(1), wire.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(reply, Message::Close(Some(frame)) if frame.code == CloseCode::Size));
        // A framing failure can end the connection after sending its code.
        drop(wire);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn malformed_frames_return_the_rfc_close_codes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let cases: &[(&[u8], u16)] = &[
            // Client text frame without a mask.
            (b"\x81\x01x", 1002),
            // Masked text frame whose sole unmasked byte is 0xff.
            (b"\x81\x81\x01\x02\x03\x04\xfe", 1007),
            // A new text message begins before the prior fragment finishes.
            (b"\x01\x80\x01\x02\x03\x04\x81\x80\x01\x02\x03\x04", 1002),
        ];
        for &(frame, code) in cases {
            let (server, mut client) = tokio::io::duplex(4096);
            let task = tokio::spawn(async move {
                run(
                    server,
                    &Limits::default(),
                    |_| -> std::future::Pending<SessionReply> {
                        panic!("malformed frame reached handler");
                    },
                )
                .await;
            });
            client.write_all(frame).await.unwrap();
            let mut closing = [0; 4];
            timeout(Duration::from_secs(1), client.read_exact(&mut closing))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&closing[..2], &[0x88, 2]);
            assert_eq!(u16::from_be_bytes([closing[2], closing[3]]), code);
            drop(client);
            timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn seeded_frame_variations_close_cleanly() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // There are no negotiated extensions, so setting any reserved bit
        // must fail regardless of the masking key and payload bytes.
        let mut seed = 38_u32;
        for sequence in 0..128 {
            let length = sequence % 64;
            let mut frame = vec![0x81 | (0x10 << (sequence % 3)), 0x80 | length as u8];
            frame.extend((0..length + 4).map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            }));
            let (server, mut client) = tokio::io::duplex(4096);
            let task = tokio::spawn(async move {
                run(
                    server,
                    &Limits::default(),
                    |_| -> std::future::Pending<SessionReply> {
                        panic!("frame with a reserved bit reached the operation");
                    },
                )
                .await;
            });
            client.write_all(&frame).await.unwrap();
            let mut close = [0; 4];
            timeout(Duration::from_secs(1), client.read_exact(&mut close))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(close, [0x88, 2, 0x03, 0xea]);
            drop(client);
            timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn disconnect_drops_active_work() {
        let (server, client) = tokio::io::duplex(4096);
        let (started, mut start) = tokio::sync::oneshot::channel();
        let (done, cleanup) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let mut started = Some(started);
            let mut done = Some(done);
            run(server, &Limits::default(), move |_| {
                let started = started.take().unwrap();
                let done = done.take().unwrap();
                async move {
                    started.send(()).unwrap();
                    let _cleanup_on_drop = done;
                    pending::<SessionReply>().await
                }
            })
            .await;
        });
        let mut wire = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        wire.send(Message::text("start")).await.unwrap();
        timeout(Duration::from_secs(1), &mut start)
            .await
            .unwrap()
            .unwrap();
        drop(wire);
        assert!(
            timeout(Duration::from_secs(1), cleanup)
                .await
                .unwrap()
                .is_err()
        );
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn missing_pong_closes_an_idle_socket() {
        use tokio::io::AsyncReadExt;

        let (server, mut client) = tokio::io::duplex(4096);
        let limits = Limits {
            idle_timeout: Duration::from_millis(40),
            write_timeout: Duration::from_millis(40),
            ..Limits::default()
        };
        let task = tokio::spawn(async move { run(server, &limits, |_| pending()).await });
        // Keep the underlying connection open, but don't run the peer until the
        // server has sent its close frame and stopped waiting for our reply.
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        let mut frames = Vec::new();
        client.read_to_end(&mut frames).await.unwrap();
        let mut expected = vec![0x89, 8]; // Ping with sequence 1.
        expected.extend_from_slice(&1u64.to_be_bytes());
        expected.extend_from_slice(&[0x88, 2]); // Close with Going Away (1001).
        expected.extend_from_slice(&1001u16.to_be_bytes());
        assert_eq!(frames, expected);
    }
}
