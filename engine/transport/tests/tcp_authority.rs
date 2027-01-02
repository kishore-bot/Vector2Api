//! HTTP/2: a request names one server, and names it the same way twice.

mod support;

use std::sync::Arc;

use http::Method;
use rustls::pki_types::ServerName;
use support::{Identity, LOOPBACK, soon};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use v2_core::Response;
use v2_runtime::{App, Reply, Route};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
/// `:status` of the static table of HPACK.
const OK: u8 = 0x88;
const BAD_REQUEST: u8 = 0x8c;

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    out.push(kind);
    out.push(flags);
    out.extend(stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// `GET /ping` for `localhost`, with these `host` fields.
fn head(hosts: &[&str]) -> Vec<u8> {
    let mut block = vec![0x82, 0x87, 0x04, 5];
    block.extend(b"/ping");
    block.extend([0x01, 9]);
    block.extend(b"localhost");
    for host in hosts {
        block.extend([0x00, 4]);
        block.extend(b"host");
        block.push(host.len() as u8);
        block.extend(host.as_bytes());
    }
    block
}

/// The first byte of the header block of the answer.
async fn status(identity: &Identity, addr: std::net::SocketAddr, hosts: &[&str]) -> u8 {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.cert.clone()).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let socket = TcpStream::connect(addr).await.unwrap();
    let mut stream = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), socket)
        .await
        .unwrap();
    let mut start = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    start.extend(frame(SETTINGS, 0, 0, &[]));
    start.extend(frame(HEADERS, 5, 1, &head(hosts)));
    stream.write_all(&start).await.unwrap();
    soon(async {
        loop {
            let mut head = [0; 9];
            stream.read_exact(&mut head).await.unwrap();
            let length = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let mut payload = vec![0; length];
            stream.read_exact(&mut payload).await.unwrap();
            if head[3] == HEADERS {
                return payload[0];
            }
        }
    })
    .await
}

#[tokio::test]
async fn a_host_that_is_not_the_authority_is_refused() {
    let identity = Identity::new();
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ping = Route::new(Method::GET, "/ping", |_, _| {
        Reply::Now(Response::json(b"\"pong\"".to_vec()))
    });
    let mut server = TcpServer::serve_on(
        listener,
        Tls::new(vec![identity.cert.clone()], identity.key.clone_key()),
        Limits::default(),
        Arc::new(App::new(vec![ping]).unwrap()),
        Arc::new(Sessions::default()),
        TcpOptions {
            http: true,
            ..TcpOptions::default()
        },
    )
    .unwrap();

    // The same server, also with the case changed or the default port written out.
    for hosts in [&[][..], &["localhost"], &["LocalHost"], &["localhost:443"]] {
        assert_eq!(status(&identity, addr, hosts).await, OK, "{hosts:?}");
    }
    for hosts in [
        &["other.test"][..],
        &["localhost:444"],
        &["localhost:80"],
        &["user@localhost"],
        &[""],
        &["localhost", "localhost"],
    ] {
        assert_eq!(status(&identity, addr, hosts).await, BAD_REQUEST, "{hosts:?}");
    }
    server.stop();
    server.stop();
    server.finished().await;
}
