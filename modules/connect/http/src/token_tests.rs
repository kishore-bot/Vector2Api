use std::sync::Mutex as Shared;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::{Endpoint, Request};

/// A login server and a service on one port. `answer` gets the head and the body of
/// each request and gives the status and the JSON.
struct Server {
    url: String,
    seen: Arc<Shared<Vec<String>>>,
}

impl Server {
    async fn start(answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let (seen, answer) = (Arc::new(Shared::new(Vec::new())), Arc::new(answer));
        let (all, host) = (seen.clone(), url.clone());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let (all, answer, host) = (all.clone(), answer.clone(), host.clone());
                tokio::spawn(async move {
                    let mut got = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let text = loop {
                        let count = socket.read(&mut buffer).await.expect("read");
                        got.extend_from_slice(&buffer[..count]);
                        let text = String::from_utf8_lossy(&got).into_owned();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                        let length = head.to_ascii_lowercase();
                        let length = length.split_once("content-length: ").and_then(|(_, rest)| rest.split("\r\n").next()?.parse().ok());
                        if count == 0 || body.len() >= length.unwrap_or(0) {
                            break text;
                        }
                    };
                    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                    all.lock().expect("lock").push(text.clone());
                    let (status, json) = answer(head, body);
                    // 0: this server hangs.
                    if status == 0 {
                        std::future::pending::<()>().await;
                    }
                    let json = json.replace("HOST", &host);
                    let reply = format!(
                        "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{json}",
                        json.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        Self { url, seen }
    }

    fn count(&self, start: &str) -> usize {
        self.seen.lock().expect("lock").iter().filter(|one| one.starts_with(start)).count()
    }

    fn endpoint(&self) -> Arc<Endpoint> {
        let policy = || Policy {
            timeout: Duration::from_secs(5),
            max_response_bytes: 1024,
            max_inflight: 64,
            max_redirects: 3,
            retries: 0,
            allow_private_hosts: vec!["127.0.0.1".into()],
        };
        let login = Login { issuer: self.url.clone(), client_id: "sh:op".into(), secret: "s3 cret/+".into() };
        Arc::new(Endpoint {
            base: self.url.clone(),
            bearer: None,
            tokens: Some(Tokens::new(login, &policy()).expect("tokens")),
            timeout: Duration::from_secs(5),
            client: Outbound::new(policy()).expect("client"),
        })
    }
}

const DOCUMENT: &str = r#"{"issuer":"HOST","token_endpoint":"HOST/token"}"#;

async fn ask(endpoint: &Arc<Endpoint>, method: Method, key: Option<&str>) -> Result<u16, Error> {
    let request = Request {
        endpoint: endpoint.clone(),
        method,
        path: "/bills".into(),
        body: Bytes::new(),
        key: key.map(str::to_owned),
    };
    endpoint.call(request).await.map(|answer| answer.status)
}

fn token(number: usize, life: u64) -> (u16, String) {
    (200, format!(r#"{{"access_token":"t{number}","token_type":"bearer","expires_in":{life}}}"#))
}

/// A whole server: `life` of its tokens, and the tokens that the service refuses.
async fn whole(life: u64, refuses: &'static str) -> Server {
    let made = AtomicUsize::new(0);
    Server::start(move |head, _| match head.split(' ').nth(1) {
        Some("/.well-known/oauth-authorization-server") => (200, DOCUMENT.into()),
        Some("/token") => token(made.fetch_add(1, SeqCst), life),
        _ if !refuses.is_empty() && head.contains(&format!("Bearer {refuses}")) => (401, "{}".into()),
        _ if head.contains("authorization: Bearer t") => (200, "1".into()),
        _ => (401, "{}".into()),
    })
    .await
}

#[tokio::test]
async fn many_calls_ask_once_with_the_id_and_the_secret_form_encoded() {
    let server = whole(900, "").await;
    let endpoint = server.endpoint();
    let calls: Vec<_> = (0..40)
        .map(|_| {
            let endpoint = endpoint.clone();
            tokio::spawn(async move { ask(&endpoint, Method::GET, None).await.map_err(|error| error.message().to_owned()) })
        })
        .collect();
    for call in calls {
        assert_eq!(call.await.expect("no panic"), Ok(200));
    }
    assert_eq!((server.count("POST /token"), server.count("GET /.well-known")), (1, 1));
    let seen = server.seen.lock().expect("lock").clone();
    let asked = seen.iter().find(|one| one.starts_with("POST /token")).expect("asked");
    let basic = format!("authorization: Basic {}", STANDARD.encode("sh%3Aop:s3+cret%2F%2B"));
    assert!(asked.contains(&basic) && asked.ends_with("\r\n\r\ngrant_type=client_credentials"), "{asked}");
    assert!(seen.iter().filter(|one| one.starts_with("GET /bills")).all(|one| one.contains("Bearer t0")));
}

#[tokio::test]
async fn a_token_is_renewed_before_it_ends_and_an_old_one_helps_out() {
    let broken = Arc::new(AtomicUsize::new(0));
    let (made, now) = (AtomicUsize::new(0), broken.clone());
    let server = Server::start(move |head, _| match head.split(' ').nth(1) {
        Some("/.well-known/oauth-authorization-server") => (200, DOCUMENT.into()),
        Some("/token") if now.load(SeqCst) == 1 => (500, "{}".into()),
        Some("/token") => token(made.fetch_add(1, SeqCst), 2),
        _ => (200, "1".into()),
    })
    .await;
    let endpoint = server.endpoint();
    let tokens = endpoint.tokens.as_ref().expect("tokens");
    assert_eq!(tokens.get().await.expect("first"), "t0");
    // After nine tenths of two seconds.
    tokio::time::sleep(Duration::from_millis(1850)).await;
    broken.store(1, SeqCst);
    assert_eq!(tokens.get().await.expect("still good"), "t0");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let error = tokens.get().await.expect_err("it ended");
    assert_eq!((error.code(), error.message()), ("E_UNAVAILABLE", "the login server gave no token"));
    broken.store(0, SeqCst);
    assert_eq!(tokens.get().await.expect("again"), "t1");
}

#[tokio::test]
async fn a_refused_token_is_renewed_once_and_only_what_may_repeat_is_sent_again() {
    let server = whole(900, "t0").await;
    let age = |endpoint: &Endpoint| {
        let tokens = endpoint.tokens.as_ref().expect("tokens");
        let old = tokens.known().expect("known");
        let made = old.made.checked_sub(Duration::from_secs(60)).expect("time");
        tokens.keep(Some(Arc::new(Token { value: old.value.clone(), made, renew: old.renew, end: old.end })));
    };
    let endpoint = server.endpoint();
    // A new token is not thrown away: the service refuses this app.
    assert_eq!(ask(&endpoint, Method::GET, None).await.expect("answer"), 401);
    assert_eq!((server.count("POST /token"), server.count("GET /bills")), (1, 1));
    age(&endpoint);
    assert_eq!(ask(&endpoint, Method::POST, None).await.expect("answer"), 401, "a write is not sent twice");
    assert_eq!(server.count("POST /bills"), 1);
    assert_eq!(ask(&endpoint, Method::POST, None).await.expect("answer"), 200, "the next one has a new token");
    let endpoint = server.endpoint();
    endpoint.tokens.as_ref().expect("tokens").keep(Some(Arc::new(Token {
        value: "t0".into(),
        made: Instant::now().checked_sub(Duration::from_secs(60)).expect("time"),
        renew: Instant::now() + Duration::from_secs(60),
        end: Instant::now() + Duration::from_secs(60),
    })));
    assert_eq!(ask(&endpoint, Method::POST, Some("bill-7")).await.expect("answer"), 200, "with a key it is");
}

#[tokio::test]
async fn a_wrong_login_server_gives_no_token_and_no_secret_in_the_text() {
    const OK: &str = r#"{"access_token":"t","token_type":"Bearer"}"#;
    for (document, status, answer, word) in [
        (r#"{"issuer":"https://other.example","token_endpoint":"HOST/token"}"#, 200, OK, "another issuer"),
        (r#"{"issuer":"HOST"}"#, 200, OK, "no address for tokens"),
        ("[]", 200, OK, "does not describe itself"),
        (r#"{"issuer":"HOST","token_endpoint":"http://10.0.0.1/token"}"#, 200, OK, "cannot be reached"),
        (r#"{"issuer":"HOST","token_endpoint":"HOST/token","token_endpoint_auth_methods_supported":["private_key_jwt"]}"#, 200, OK, "takes no client_secret"),
        (DOCUMENT, 401, "{}", "Check client_id"),
        (DOCUMENT, 302, "{}", "no token"),
        (DOCUMENT, 200, r#"{"access_token":"t","token_type":"DPoP"}"#, "no bearer token"),
        (DOCUMENT, 200, r#"{"access_token":"a\r\nx: y","token_type":"Bearer"}"#, "is no token"),
        (DOCUMENT, 200, "{", "is no token"),
    ] {
        let server = Server::start(move |head, _| match head.split(' ').nth(1) {
            Some("/token") => (status, answer.to_owned()),
            Some("/bills") => (200, "1".into()),
            _ => (200, document.to_owned()),
        })
        .await;
        let error = ask(&server.endpoint(), Method::GET, None).await.expect_err(word);
        assert!(error.message().contains(word) && !error.message().contains("s3"), "{word}: {}", error.message());
        assert_eq!(server.count("GET /bills"), 0, "{word}: nothing is sent without a token");
    }
}

#[tokio::test]
async fn the_second_place_counts_and_a_server_may_want_the_secret_in_the_form() {
    let server = Server::start(|head, body| match head.split(' ').nth(1) {
        Some("/.well-known/openid-configuration") => {
            let ways = r#""token_endpoint_auth_methods_supported":["client_secret_post"]"#;
            (200, format!(r#"{{"issuer":"HOST","token_endpoint":"HOST/token",{ways}}}"#))
        }
        Some("/token") if body.contains("&client_id=sh%3Aop&client_secret=s3+cret%2F%2B") && !head.contains("Basic") => token(7, 60),
        Some("/bills") => (200, "1".into()),
        _ => (404, "{}".into()),
    })
    .await;
    assert_eq!(ask(&server.endpoint(), Method::GET, None).await.expect("answer"), 200);
}

#[tokio::test]
async fn callers_that_wait_for_a_dead_server_fail_together() {
    let server = Server::start(|_, _| {
        std::thread::sleep(Duration::from_millis(50));
        (500, "{}".into())
    })
    .await;
    let endpoint = server.endpoint();
    let calls: Vec<_> = (0..30)
        .map(|_| {
            let endpoint = endpoint.clone();
            tokio::spawn(async move { ask(&endpoint, Method::GET, None).await.is_err() })
        })
        .collect();
    for call in calls {
        assert!(call.await.expect("no panic"));
    }
    assert!(server.count("GET /.well-known") <= 3, "{} tries", server.count("GET /.well-known"));
}

#[tokio::test]
async fn a_login_server_that_hangs_does_not_hold_calls_that_have_a_good_token() {
    let server = Server::start(|head, _| match head.split(' ').nth(1) {
        Some("/bills") => (200, "1".into()),
        _ => (0, String::new()),
    })
    .await;
    let endpoint = server.endpoint();
    let tokens = endpoint.tokens.as_ref().expect("tokens");
    let soon = Instant::now() + Duration::from_secs(30);
    tokens.keep(Some(Arc::new(Token { value: "t0".into(), made: Instant::now(), renew: Instant::now(), end: soon })));
    let began = Instant::now();
    let (first, others) = tokio::join!(ask(&endpoint, Method::GET, None), async {
        // While the first one asks, the others go on with the old token at once.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let began = Instant::now();
        for _ in 0..5 {
            assert_eq!(ask(&endpoint, Method::GET, None).await.expect("answer"), 200);
        }
        began.elapsed()
    });
    assert_eq!(first.expect("the old token is good"), 200);
    assert!(others < Duration::from_secs(1) && began.elapsed() < Duration::from_secs(4), "{others:?}");
    // And nobody asks again at once.
    let began = Instant::now();
    assert_eq!(ask(&endpoint, Method::GET, None).await.expect("answer"), 200);
    assert!(began.elapsed() < Duration::from_secs(1));
    // Without a token the failure comes before the call itself is over.
    tokens.keep(None);
    let error = ask(&server.endpoint(), Method::GET, None).await.expect_err("nothing to use");
    assert_eq!(error.message(), SILENT);
}
