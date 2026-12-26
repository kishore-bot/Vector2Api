//! WebSocket connections over real sockets.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Method, Request, StatusCode};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use v2_core::Response;
use v2_kit::{TestServer, soon};
use v2_runtime::{Reply, Route};
use v2_transport::protocol::Protocols;
use v2_transport::{Limits, frame};
use v2_websocket::WebSocket;

async fn start(origins: Option<&str>) -> TestServer {
    let echo = Route::new(Method::POST, "/echo", |_, body| {
        Reply::Now(Response::empty(StatusCode::OK).body(body))
    });
    let mut protocols = Protocols::default();
    if let Some(origin) = origins {
        protocols.upgrades.push(Arc::new(WebSocket {
            origins: vec![origin.into()],
        }));
    }
    TestServer::start(vec![echo], Limits::default(), protocols).await
}

fn opening(path: &str, origin: Option<&'static str>) -> Request<()> {
    let mut request = format!("wss://localhost{path}")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert("vector-method", HeaderValue::from_static("POST"));
    if let Some(origin) = origin {
        headers.insert("origin", HeaderValue::from_static(origin));
    }
    request
}

async fn open(
    server: &TestServer,
    request: Request<()>,
) -> Result<WebSocketStream<TlsStream<TcpStream>>, StatusCode> {
    let tls = server.connect(b"http/1.1").await;
    match soon(tokio_tungstenite::client_async(request, tls)).await {
        Ok((socket, _)) => Ok(socket),
        Err(Error::Http(refusal)) => Err(refusal.status()),
        Err(other) => panic!("{other}"),
    }
}

#[tokio::test]
async fn messages_run_the_route_in_order() {
    let mut server = start(Some("https://a.example")).await;
    let mut socket = open(&server, opening("/echo", Some("https://a.example")))
        .await
        .unwrap();
    for text in ["one", "two"] {
        socket.send(Message::text(text)).await.unwrap();
        let answer = soon(socket.next()).await.unwrap().unwrap();
        assert_eq!(
            answer.into_data(),
            frame(200, Bytes::from_static(text.as_bytes()))
        );
    }
    // A stop ends open sockets.
    server.tcp.stop();
    assert!(!matches!(
        soon(socket.next()).await,
        Some(Ok(Message::Binary(_)))
    ));
    assert_eq!(soon(server.tcp.finished()).await, 0);
}

#[tokio::test]
async fn pages_routes_and_listeners_that_do_not_fit_are_refused() {
    let server = start(Some("https://a.example")).await;
    let refused = async |path: &str, origin| open(&server, opening(path, origin)).await.err();
    assert_eq!(
        refused("/echo", Some("https://b.example")).await,
        Some(StatusCode::FORBIDDEN)
    );
    assert_eq!(refused("/none", None).await, Some(StatusCode::NOT_FOUND));
    let mut old = opening("/echo", None);
    old.headers_mut()
        .insert("sec-websocket-version", HeaderValue::from_static("8"));
    assert_eq!(
        open(&server, old).await.err(),
        Some(StatusCode::UPGRADE_REQUIRED)
    );
    let bare = start(None).await;
    assert_eq!(
        open(&bare, opening("/echo", None)).await.err(),
        Some(StatusCode::NOT_FOUND)
    );
}
