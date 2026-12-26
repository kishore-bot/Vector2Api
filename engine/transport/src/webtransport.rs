//! An opt-in HTTP/3 listener for one WebTransport session per QUIC connection.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h3::ConnectionState;
use h3::error::Code;
use h3::ext::Protocol;
use h3::quic::{RecvStream, SendStream, StreamId};
use h3::server::RequestStream;
use h3::stream::BufRecvStream;
use h3_datagram::datagram_handler::{DatagramReader, DatagramSender, HandleDatagramsExt};
use h3_quinn::datagram::{RecvDatagramHandler, SendDatagramHandler};
use http::{Method, Response, StatusCode};
use quinn::{Endpoint, EndpointConfig, Incoming, TokioRuntime, VarInt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use v2_runtime::Service;
use v2_security::edge::{Extra, add_missing};

use crate::http3::{bind, quic_settings};
use crate::session::{SessionRoute, Sessions, frame};
use crate::websocket::origin_allowed;
use crate::{Limits, Tls};

const SESSION_TIME: Duration = Duration::from_secs(3600);
const MAX_STREAMS: usize = 8;
const MAX_MESSAGE: usize = 64 * 1024;
const MAX_DATAGRAM: usize = 1200;
const BIDI_STREAM_TYPE: u64 = 0x41;

type Connection = h3::server::Connection<h3_quinn::Connection, Bytes>;
type Bidi = h3_quinn::BidiStream<Bytes>;

/// A dedicated UDP listener. Dropping it closes the endpoint and cancels operations.
pub struct WebTransport {
    endpoint: Endpoint,
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl WebTransport {
    /// Binds a WebTransport listener inside the current Tokio runtime. A
    /// browser's Origin must be one of `origins`, as for WebSocket.
    pub fn serve(
        addr: SocketAddr,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        origins: Vec<String>,
    ) -> io::Result<Self> {
        let endpoint_config = EndpointConfig::new(Arc::new(tls.reset_key()));
        let mut config = quinn::ServerConfig::with_crypto(tls.into_quic()?);
        let mut transport = quic_settings(&limits)?;
        transport
            .datagram_receive_buffer_size(Some(16 * 1024))
            .datagram_send_buffer_size(16 * 1024);
        config.transport_config(Arc::new(transport));
        let endpoint = Endpoint::new(
            endpoint_config,
            Some(config),
            bind(addr, false)?,
            Arc::new(TokioRuntime),
        )?;
        let addr = endpoint.local_addr()?;
        let task = tokio::spawn(serve(
            endpoint.clone(),
            Arc::new(limits),
            service,
            sessions,
            origins.into(),
        ));
        Ok(Self {
            endpoint,
            addr,
            task,
        })
    }

    /// Returns the address and actual UDP port.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for WebTransport {
    fn drop(&mut self) {
        self.endpoint
            .close(VarInt::from_u32(0x100), b"server shutdown");
        self.task.abort();
    }
}

async fn serve(
    endpoint: Endpoint,
    limits: Arc<Limits>,
    service: Arc<dyn Service>,
    sessions: Arc<Sessions>,
    origins: Arc<[String]>,
) {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = tasks.join_next(), if !tasks.is_empty() => {}
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                if tasks.len() >= limits.max_connections {
                    incoming.refuse();
                } else if !incoming.remote_address_validated() {
                    let _ = incoming.retry();
                } else {
                    tasks.spawn(serve_connection(
                        incoming, limits.clone(), service.clone(), sessions.clone(), origins.clone(),
                    ));
                }
            }
        }
    }
}

async fn serve_connection(
    incoming: Incoming,
    limits: Arc<Limits>,
    service: Arc<dyn Service>,
    sessions: Arc<Sessions>,
    origins: Arc<[String]>,
) {
    let handshake = async {
        let quic = incoming.await.ok()?;
        let mut conn: Connection = h3::server::builder()
            .max_field_section_size(limits.max_header_bytes)
            .enable_datagram(true)
            .enable_extended_connect(true)
            .enable_webtransport(true)
            .max_webtransport_sessions(1)
            .build(h3_quinn::Connection::new(quic.clone()))
            .await
            .ok()?;
        let (request, mut connect) = conn.accept().await.ok()??.resolve_request().await.ok()?;
        let settings = conn.settings();
        if request.method() != Method::CONNECT
            || request.extensions().get::<Protocol>() != Some(&Protocol::WEB_TRANSPORT)
            || !settings.enable_webtransport()
            || !settings.enable_datagram()
        {
            reject(
                &quic,
                connect,
                v2_core::Error::BadRequest.into(),
                service.default_headers(),
            )
            .await;
            return None;
        }
        let (parts, _) = request.into_parts();
        // Browsers send no credentials on WebTransport, but any page could
        // read a public answer. The Origin check stops that, as for WebSocket.
        if !origin_allowed(&parts.headers, &origins) {
            reject(
                &quic,
                connect,
                v2_core::Error::Forbidden.into(),
                service.default_headers(),
            )
            .await;
            return None;
        }
        let route = match SessionRoute::admit(
            service.clone(),
            &sessions,
            parts.uri,
            parts.headers,
            quic.remote_address().ip(),
        ) {
            Ok(route) => Arc::new(route),
            Err(error) => {
                reject(&quic, connect, error, service.default_headers()).await;
                return None;
            }
        };
        let mut accepted = Response::builder()
            .status(StatusCode::OK)
            .header("sec-webtransport-http3-draft", "draft02")
            .body(())
            .expect("static response");
        add_missing(accepted.headers_mut(), service.default_headers());
        connect.send_response(accepted).await.ok()?;
        Some((quic, conn, connect, route))
    };
    let Ok(Some((quic, conn, connect, route))) = timeout(limits.handshake_timeout, handshake).await
    else {
        return;
    };
    let _ = timeout(SESSION_TIME, session(conn, connect, route, limits)).await;
    quic.close(VarInt::from_u32(0x100), b"session closed");
}

async fn reject(
    quic: &quinn::Connection,
    mut connect: RequestStream<Bidi, Bytes>,
    error: v2_core::Response,
    extra: &Extra,
) {
    let mut response = Response::new(());
    *response.status_mut() = error.status;
    response.headers_mut().extend(error.headers);
    add_missing(response.headers_mut(), extra);
    let _ = connect.send_response(response).await;
    if !error.body.is_empty() {
        let _ = connect.send_data(error.body).await;
    }
    let _ = connect.finish().await;
    // Keep the connection alive briefly so the refusal can reach the client.
    let flush = (quic.rtt() * 4).clamp(Duration::from_millis(100), Duration::from_millis(500));
    let _ = timeout(flush, quic.closed()).await;
}

async fn session(
    mut conn: Connection,
    mut connect: RequestStream<Bidi, Bytes>,
    route: Arc<SessionRoute>,
    limits: Arc<Limits>,
) {
    let id = connect.id();
    let max_streams = MAX_STREAMS.min(limits.max_streams_per_connection as usize);
    let mut streams = JoinSet::new();
    tokio::select! {
        // CONNECT stays open until the client sends the close capsule, FIN, or RESET.
        // This listener accepts only operation traffic on WebTransport data streams.
        _ = connect.recv_data() => {}
        _ = datagrams(conn.get_datagram_reader(), conn.get_datagram_sender(id), id, &route, &limits),
            if route.is_query() => {}
        () = async {
            loop {
                tokio::select! {
                    biased;
                    _ = streams.join_next(), if !streams.is_empty() => {}
                    next = poll_fn(|cx| {
                        // Keep HTTP/3 control and QPACK streams driven. Unidirectional
                        // application streams cannot carry request/response messages.
                        let _ = conn.inner.poll_control(cx)?;
                        for (_, mut stream) in conn.inner.accepted_streams_mut().wt_uni_streams.drain(..) {
                            stream.stop_sending(Code::H3_REQUEST_REJECTED.value());
                        }
                        conn.inner.poll_accept_bi(cx)
                    }) => {
                        let Ok(mut stream) = next else { break };
                        if streams.len() >= max_streams {
                            stream.stop_sending(Code::H3_REQUEST_REJECTED.value());
                            stream.reset(Code::H3_REQUEST_REJECTED.value());
                        } else {
                            streams.spawn(stream_messages(stream, id, route.clone(), limits.clone()));
                        }
                    }
                }
            }
        } => {}
    }
}

async fn datagrams(
    mut reader: DatagramReader<RecvDatagramHandler>,
    mut sender: DatagramSender<SendDatagramHandler, Bytes>,
    id: StreamId,
    route: &SessionRoute,
    limits: &Limits,
) {
    while let Ok(request) = reader.read_datagram().await {
        if request.stream_id() != id
            || request.payload().len() > MAX_DATAGRAM.min(limits.max_body_bytes)
        {
            continue;
        }
        let mut reply = route.invoke(request.into_payload(), limits).await;
        if reply.parts.is_some() {
            reply.status = StatusCode::METHOD_NOT_ALLOWED;
            reply.body = Bytes::new();
        } else if reply.body.len() > MAX_DATAGRAM - 2 {
            reply.status = StatusCode::PAYLOAD_TOO_LARGE;
            reply.body = Bytes::new();
        }
        let body = std::mem::take(&mut reply.body);
        if sender
            .send_datagram(frame(reply.status.as_u16(), body))
            .is_ok()
        {
            reply.complete();
        }
    }
}

async fn stream_messages(
    stream: Bidi,
    id: StreamId,
    route: Arc<SessionRoute>,
    limits: Arc<Limits>,
) {
    let mut stream = BufRecvStream::<_, Bytes>::new(stream);
    let handshake = async {
        Ok::<_, io::Error>(
            read_varint(&mut stream).await? == BIDI_STREAM_TYPE
                && read_varint(&mut stream).await? == id.into_inner(),
        )
    };
    if !matches!(timeout(limits.idle_timeout, handshake).await, Ok(Ok(true))) {
        stream.stop_sending(Code::H3_REQUEST_REJECTED.value());
        stream.reset(Code::H3_REQUEST_REJECTED.value());
        return;
    }
    let max_message = MAX_MESSAGE.min(limits.max_body_bytes);
    while let Ok(Ok(Some(message))) =
        timeout(limits.idle_timeout, read_message(&mut stream, max_message)).await
    {
        let mut reply = route.invoke(message, &limits).await;
        let write = async {
            let body = std::mem::take(&mut reply.body);
            write_message(&mut stream, reply.status.as_u16(), body).await?;
            if let Some(mut parts) = reply.parts.take() {
                while let Some(part) = parts.next().await {
                    let part = part.map_err(|_| io::Error::other("operation stream failed"))?;
                    write_message(&mut stream, reply.status.as_u16(), part).await?;
                }
                write_message(&mut stream, 0, Bytes::new()).await?;
            }
            Ok::<_, io::Error>(())
        };
        if !matches!(timeout(limits.write_timeout, write).await, Ok(Ok(()))) {
            stream.reset(Code::H3_REQUEST_CANCELLED.value());
            return;
        }
        reply.complete();
    }
    let _ = timeout(limits.write_timeout, stream.shutdown()).await;
}

async fn read_varint(stream: &mut BufRecvStream<Bidi, Bytes>) -> io::Result<u64> {
    let first = stream.read_u8().await?;
    let extra = (1usize << (first >> 6)) - 1;
    let mut rest = [0; 8];
    stream.read_exact(&mut rest[..extra]).await?;
    let mut value = u64::from(first & 0x3f);
    for byte in &rest[..extra] {
        value = (value << 8) | u64::from(*byte);
    }
    Ok(value)
}

async fn read_message(
    stream: &mut BufRecvStream<Bidi, Bytes>,
    max_message: usize,
) -> io::Result<Option<Bytes>> {
    let mut prefix = [0; 4];
    if stream.read(&mut prefix[..1]).await? == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut prefix[1..]).await?;
    let size = u32::from_be_bytes(prefix) as usize;
    if size > max_message {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut body = vec![0; size];
    stream.read_exact(&mut body).await?;
    Ok(Some(Bytes::from(body)))
}

async fn write_message(
    stream: &mut BufRecvStream<Bidi, Bytes>,
    status: u16,
    body: Bytes,
) -> io::Result<()> {
    if body.len() > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reply too large",
        ));
    }
    let reply = frame(status, body);
    stream.write_u32(reply.len() as u32).await?;
    stream.write_all(&reply).await
}
