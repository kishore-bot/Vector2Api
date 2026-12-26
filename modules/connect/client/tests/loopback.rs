//! Loopback tests: a fake HTTP server on 127.0.0.1 answers the client.
//! Written to compile only; they are not run until the owner says so.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use v2_client::{Client, Kind, Options, Request};

/// Serve one connection: read the head, then answer with `reply` and close.
async fn serve_once(reply: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        socket.write_all(reply).await.expect("write");
        socket.shutdown().await.ok();
    });
    format!("http://{addr}/check")
}

#[tokio::test]
async fn get_returns_status_headers_and_body() {
    let url = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\nX-Note: yes\r\n\r\nhello").await;
    let client = Client::new(Options::default()).expect("client");
    let mut response = client.send(Request::get(url)).await.expect("send");
    assert_eq!(response.status(), 200);
    assert_eq!(response.header("x-note"), Some("yes"));
    let body = response.body().read_all(1024).await.expect("body");
    assert_eq!(body, b"hello");
}

#[tokio::test]
async fn body_over_limit_is_too_large() {
    let url = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789").await;
    let client = Client::new(Options::default()).expect("client");
    let mut response = client.send(Request::get(url)).await.expect("send");
    let error = response.body().read_all(4).await.expect_err("limit");
    assert_eq!(error.kind(), Kind::TooLarge);
}

#[tokio::test]
async fn redirect_is_returned_not_followed() {
    let url = serve_once(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    let client = Client::new(Options::default()).expect("client");
    let response = client.send(Request::get(url)).await.expect("send");
    assert_eq!(response.status(), 302);
}

#[tokio::test]
async fn plain_http_to_a_public_name_is_refused_before_any_connection() {
    let client = Client::new(Options::default()).expect("client");
    let error = client
        .send(Request::get("http://example.com/plain"))
        .await
        .expect_err("refused");
    assert_eq!(error.kind(), Kind::Refused);
    assert!(!error.may_have_sent());
}

#[test]
fn client_owned_headers_are_refused() {
    assert!(Request::get("https://example.com/").header("host", "x").is_err());
    assert!(Request::post("https://example.com/").header("content-length", "3").is_err());
    assert!(Request::post("https://example.com/").header("transfer-encoding", "chunked").is_err());
    assert!(Request::get("https://example.com/").header("x-custom", "ok").is_ok());
}

#[test]
fn default_options_are_valid() {
    assert!(Options::default().validate().is_ok());
}

#[test]
fn debug_text_does_not_show_headers_or_body() {
    let request = Request::post("https://example.com/v1/x")
        .header("authorization", "Bearer secret-value")
        .expect("header")
        .body("user text");
    let shown = format!("{request:?}");
    assert!(!shown.contains("secret-value"));
    assert!(!shown.contains("user text"));
}

/// The body comes later than `total`: only the wait for each piece is limited.
#[tokio::test]
async fn body_idle_lets_a_body_outlast_the_total_time() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 1024];
        let _ = socket.read(&mut buf).await.expect("read");
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\na").await.expect("head");
        tokio::time::sleep(Duration::from_millis(400)).await;
        socket.write_all(b"b").await.expect("rest");
    });
    let options = Options { total: Duration::from_millis(200), ..Options::default() };
    let client = Client::new(options).expect("client");
    let request = Request::get(format!("http://{addr}/slow")).body_idle(Duration::from_secs(5));
    let mut response = client.send(request).await.expect("send");
    assert_eq!(response.body().read_all(16).await.expect("body"), b"ab");
}
