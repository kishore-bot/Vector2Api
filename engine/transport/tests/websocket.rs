//! Session routes over real sockets: the handshake and who may open one.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Method, Request, StatusCode};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use v2_core::Response;
use v2_kit::{TestServer, soon};
use v2_runtime::{Frame, Received, Reply, Route, SessionInput, SessionRule};
use v2_security::Origins;
use v2_transport::Limits;
use v2_transport::protocol::Protocols;

/// Sends back the first message and ends.
async fn start() -> TestServer {
    let rule = SessionRule {
        input: SessionInput::Bytes,
        origins: Arc::new(Origins::new(&["https://a.example".to_owned()])),
        protocols: Vec::new(),
    };
    let echo = Route::new(Method::GET, "/echo", |call, _| {
        let link = call.session.expect("a session route");
        let (changed, mut wait) = tokio::sync::mpsc::unbounded_channel();
        link.on_change(move || {
            let _ = changed.send(());
        });
        Reply::Later(Box::pin(async move {
            loop {
                match link.receive() {
                    Received::Message(v2_runtime::Incoming::Bytes(bytes)) => {
                        link.send(Frame::Binary(bytes));
                        break;
                    }
                    Received::Wait => {
                        wait.recv().await;
                    }
                    _ => break,
                }
            }
            Response::empty(StatusCode::OK)
        }))
    })
    .session(rule);
    TestServer::start(vec![echo], Limits::default(), Protocols::default()).await
}

fn opening(path: &str, origin: Option<&'static str>) -> Request<()> {
    let mut request = format!("wss://localhost{path}").into_client_request().unwrap();
    if let Some(origin) = origin {
        request.headers_mut().insert("origin", HeaderValue::from_static(origin));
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
async fn a_message_comes_back_and_the_end_of_the_handler_is_1000() {
    let server = start().await;
    let mut socket = open(&server, opening("/echo", Some("https://a.example"))).await.unwrap();
    socket.send(Message::binary("one")).await.unwrap();
    let answer = soon(socket.next()).await.unwrap().unwrap();
    assert_eq!(answer, Message::binary("one"));
    let close = soon(socket.next()).await.unwrap().unwrap();
    assert!(matches!(close, Message::Close(Some(frame)) if u16::from(frame.code) == 1000));
}

#[tokio::test]
async fn pages_paths_and_versions_that_do_not_fit_are_refused() {
    let server = start().await;
    let refused = async |path: &str, origin| open(&server, opening(path, origin)).await.err();
    assert_eq!(refused("/echo", Some("https://b.example")).await, Some(StatusCode::FORBIDDEN));
    assert_eq!(refused("/none", None).await, Some(StatusCode::NOT_FOUND));
    let mut old = opening("/echo", None);
    old.headers_mut().insert("sec-websocket-version", HeaderValue::from_static("8"));
    assert_eq!(open(&server, old).await.err(), Some(StatusCode::UPGRADE_REQUIRED));
}
