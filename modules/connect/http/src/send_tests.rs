use super::*;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

fn policy() -> Policy {
    Policy {
        timeout: Duration::from_secs(2),
        max_response_bytes: 256,
        retries: 0,
        max_redirects: 3,
        max_inflight: 2,
        allow_private_hosts: vec!["127.0.0.1".into()],
    }
}

fn response(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len(),
    )
}

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    (listener, url)
}

async fn head(socket: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    while head.len() < 8192 && !head.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let count = socket.read(&mut buffer).await.expect("read request");
        if count == 0 {
            break;
        }
        head.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn serve(listener: TcpListener, replies: Vec<String>) -> JoinHandle<Vec<String>> {
    tokio::spawn(async move {
        let mut seen = Vec::new();
        for reply in replies {
            let (mut socket, _) = listener.accept().await.expect("accept");
            seen.push(head(&mut socket).await);
            socket.write_all(reply.as_bytes()).await.expect("write response");
            socket.shutdown().await.expect("close socket");
        }
        seen
    })
}

async fn get(outbound: &Outbound, base: &str) -> Result<Answer, Error> {
    outbound.send(base, Method::GET, "/check", Vec::new(), Bytes::new(), None).await
}

#[test]
fn addresses_are_bounded_and_paths_keep_the_origin() {
    let base = "https://api.example.test/v1";
    assert!(check_base(base).is_ok());
    assert!(check_base("https://secret@api.example.test/").is_err());
    assert!(check_base("https://api.example.test:bogus/").is_err());
    assert!(check_base("https://api.example.test:0/").is_err());
    assert!(check_base("https://api.example.test/?key=value").is_err());
    assert!(check_base("https://[::1]/").is_ok());
    assert!(target::initial(base, "//other.example.test/").is_err());
    assert!(target::initial(base, "/\\other.example.test/").is_err());
    let uri = target::initial(base, "/latest?day=1").expect("relative path");
    assert_eq!(uri.to_string(), "https://api.example.test/v1/latest?day=1");
    let uri = target::redirect(&uri, "../new?q=x#fragment").expect("relative location");
    assert_eq!(uri.to_string(), "https://api.example.test/new?q=x");
    let uri = target::redirect(&uri, "?q=y").expect("query location");
    assert_eq!(uri.to_string(), "https://api.example.test/new?q=y");
    assert!(!target::host_matches(&uri, "*.example.test"));
    assert!(!target::host_matches(&uri, "example.test"));
}

#[tokio::test]
async fn redirect_to_unlisted_loopback_name_is_refused() {
    let (listener, base) = listen().await;
    let port = listener.local_addr().expect("address").port();
    let server = serve(listener, vec![response(302, &format!("Location: http://localhost:{port}/inner\r\n"), "")]);
    let outbound = Outbound::new(policy()).expect("client");
    let error = get(&outbound, &base).await.err().expect("blocked redirect");
    assert!(!error.message().contains("localhost"));
    assert!(error.message().contains("refused"));
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server").len(), 1);
}

#[tokio::test]
async fn loopback_resolution_is_refused_even_when_a_different_private_host_is_allowed() {
    let outbound = Outbound::new(policy()).expect("client");
    let error = get(&outbound, "http://localhost:1").await.err().expect("blocked destination");
    assert!(error.message().contains("refused"));
}

#[tokio::test]
async fn redirect_to_an_allowlisted_host_at_another_port_uses_the_public_guard() {
    let (listener, base) = listen().await;
    let (target, next_base) = listen().await;
    let server = serve(listener, vec![response(302, &format!("Location: {next_base}/next\r\n"), "")]);
    let outbound = Outbound::new(policy()).expect("client");
    let error = get(&outbound, &base).await.err().expect("blocked redirect");
    assert!(error.message().contains("refused"));
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server").len(), 1);
    assert!(tokio::time::timeout(Duration::from_millis(30), target.accept()).await.is_err());
}

#[tokio::test]
async fn a_same_origin_redirect_keeps_credentials_and_returns_the_json() {
    let (listener, base) = listen().await;
    let server = serve(listener, vec![
        response(302, "Location: /next\r\n", ""),
        response(200, "", r#"{"value":1}"#),
    ]);
    let outbound = Outbound::new(policy()).expect("client");
    let answer = outbound.send(
        &base, Method::GET, "/check",
        vec![("authorization".into(), "Bearer fixture-secret".into())],
        Bytes::new(), Some("fixture-key"),
    ).await.expect("outbound call");
    assert_eq!((answer.status, answer.body.as_slice()), (200, br#"{"value":1}"#.as_slice()));
    let seen = tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server");
    assert!(seen[0].starts_with("GET /check HTTP/1.1"));
    assert!(seen[1].starts_with("GET /next HTTP/1.1"));
    assert!(seen.iter().all(|head| head.contains("fixture-secret")));
}

#[tokio::test]
async fn a_limit_has_a_fixed_text_and_a_no_keeps_only_its_status() {
    let (listener, base) = listen().await;
    let server = serve(listener, vec![
        response(200, "", &"x".repeat(257)),
        response(404, "", "missing-fixture-secret"),
    ]);
    let outbound = Outbound::new(policy()).expect("client");
    let error = get(&outbound, &base).await.err().expect("too large");
    assert!(error.message().contains("larger"));
    let answer = outbound.send(&base, Method::GET, "/check?token=fixture-secret",
        vec![("authorization".into(), "Bearer fixture-secret".into())], Bytes::new(), None,
    ).await.expect("an answer that is not yes");
    assert_eq!((answer.status, answer.body.len()), (404, 0));
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server").len(), 2);
}

#[tokio::test]
async fn timeout_covers_the_body() {
    let (listener, base) = listen().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        head(&mut socket).await;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{").await.expect("write");
        sleep(Duration::from_secs(2)).await;
    });
    let outbound = Outbound::new(Policy { timeout: Duration::from_millis(150), ..policy() }).expect("client");
    let error = get(&outbound, &base).await.err().expect("deadline");
    assert!(error.message().contains("time"));
    server.abort();
}

#[tokio::test]
async fn a_full_client_refuses_without_waiting() {
    let outbound = Outbound::new(Policy { max_inflight: 1, ..policy() }).expect("client");
    let _first = outbound.calls.try_acquire().expect("first seat");
    let error = get(&outbound, "http://localhost:1").await.err().expect("second seat");
    assert_eq!(error.message(), "too many HTTP calls are running");
}

#[tokio::test]
async fn only_safe_methods_or_keyed_writes_are_retried() {
    let (listener, base) = listen().await;
    let server = serve(listener, vec![
        response(503, "", ""),
        response(503, "", ""),
        response(200, "", "{}"),
        response(503, "", ""),
        response(200, "", "{}"),
    ]);
    let outbound = Outbound::new(Policy { retries: 1, ..policy() }).expect("client");
    let answer = outbound.send(&base, Method::POST, "/plain", Vec::new(), Bytes::new(), None)
        .await.expect("the status of the first try");
    assert_eq!(answer.status, 503, "a plain write is not sent twice");
    assert!(get(&outbound, &base).await.is_ok_and(|answer| answer.status == 200));
    assert!(outbound.send(&base, Method::POST, "/keyed", Vec::new(), Bytes::new(), Some("one"))
        .await.is_ok_and(|answer| answer.status == 200));
    let seen = tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server");
    assert!(seen[0].starts_with("POST /plain "));
    assert!(seen[1..3].iter().all(|head| head.starts_with("GET /check ")));
    assert!(seen[3..].iter().all(|head| head.starts_with("POST /keyed ") && head.contains("idempotency-key: one")));
}

#[test]
fn redirects_do_not_downgrade_or_move_bodies_to_another_origin() {
    let mut call = Call {
        uri: "https://api.example.test/v1".parse().expect("URI"),
        method: Method::POST,
        headers: vec![("authorization".into(), "Bearer fixture-secret".into())],
        body: Bytes::from_static(b"private request"),
        key: Some("one"),
        private_allowed: true,
    };
    assert!(call.redirect(307, "https://other.example.test/v1").is_err());
    assert!(call.redirect(303, "http://127.0.0.1/").is_err());
    assert!(call.redirect(303, "https://other.example.test/v1").is_ok());
    assert_eq!(call.method, Method::GET);
    assert!(call.body.is_empty());
    assert!(call.key.is_none());
    assert!(call.headers.is_empty());
    assert!(!call.private_allowed);
}

#[tokio::test]
async fn repeated_redirects_stop_at_the_limit() {
    let (listener, base) = listen().await;
    let server = serve(listener, vec![
        response(302, "Location: /again\r\n", ""),
        response(302, "Location: /again\r\n", ""),
    ]);
    let outbound = Outbound::new(Policy { max_redirects: 1, ..policy() }).expect("client");
    let error = get(&outbound, &base).await.err().expect("too many redirects");
    assert_eq!(error.message(), "the HTTP call reached its redirect limit");
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), server).await.expect("bounded wait").expect("server").len(), 2);
}

#[test]
fn retry_after_cannot_extend_the_backoff_limit() {
    assert_eq!(retry_delay(None, 0), Some(Duration::from_millis(100)));
    assert_eq!(retry_delay(Some("2"), 0), Some(Duration::from_secs(2)));
    assert_eq!(retry_delay(Some("10"), 0), None);
    assert_eq!(retry_delay(Some("unrecognized"), 0), None);
}
