//! Behaviour of the HTTP/3 server over real UDP sockets.

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Buf, Bytes};
use h3::error::Code;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use support::{Client, Identity, LOOPBACK, Relay, answer, request, serve, soon, until};
use tokio::sync::{Semaphore, mpsc};
use v2_core::pulse::{EventKind, Outcome, Pulse, SpanKind};
use v2_core::{Broken, Parts, Response};
use v2_router::{Param, QuerySchema};
use v2_runtime::{App, Reply, Route};
use v2_security::{Caller, StaticTokens};
use v2_transport::{Limits, Listen, Stats};

fn text(body: impl Into<String>) -> Response {
    Response::json(body.into().into_bytes())
}

fn ping() -> Route {
    Route::new(Method::GET, "/ping", |_, _| Reply::Now(text("\"pong\"")))
}

/// Returns the length of the body it received.
fn upload() -> Route {
    Route::new(Method::POST, "/upload", |_, body: Bytes| {
        Reply::Now(text(body.len().to_string()))
    })
}

/// `GET /wait` answers once the test adds a permit. `started` counts handlers
/// that began, `dropped` the ones that ended for any reason.
#[derive(Clone)]
struct Gate {
    open: Arc<Semaphore>,
    started: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, SeqCst);
    }
}

impl Gate {
    fn new() -> Self {
        Self {
            open: Arc::new(Semaphore::new(0)),
            started: Arc::default(),
            dropped: Arc::default(),
        }
    }

    fn route(&self) -> Route {
        let gate = self.clone();
        Route::new(Method::GET, "/wait", move |_, _| {
            let gate = gate.clone();
            Reply::Later(Box::pin(async move {
                let _count = CountDrop(gate.dropped.clone());
                gate.started.fetch_add(1, SeqCst);
                gate.open.acquire().await.unwrap().forget();
                text("\"done\"")
            }))
        })
    }

    async fn wait_started(&self, n: usize) {
        until(|| self.started.load(SeqCst) == n).await;
    }
}

fn short(change: impl FnOnce(&mut Limits)) -> Limits {
    let mut limits = Limits::default();
    change(&mut limits);
    limits
}

fn has_code(body: &Bytes, code: &str) -> bool {
    body.starts_with(format!(r#"{{"error":{{"code":"{code}","message":""#).as_bytes())
}

#[tokio::test]
async fn pulse_records_safe_routes_and_transport_outcomes() {
    let gate = Gate::new();
    let pulse = Arc::new(Pulse::new(12, 1, Duration::MAX).unwrap());
    let auth = Arc::new(StaticTokens::new(&[(
        "private-token",
        Caller { id: 12, tenant: 42 },
    )]));
    let private = Route::new(Method::GET, "/items/{id}", |_, _| Reply::Now(text("42")))
        .query(QuerySchema::new(vec![Param::text("q", 32)]))
        .bearer(auth);
    let app = App::new(vec![private, gate.route()])
        .unwrap()
        .with_pulse(pulse.clone());
    let server = Identity::new().serve_app(
        Listen::On(LOOPBACK.parse().unwrap()),
        app,
        short(|limits| {
            limits.max_inflight = 1;
            limits.request_deadline = Duration::from_secs(1);
        }),
    );
    let client = Client::connect(&server).await;
    let get = request("GET", "/items/private-id?q=private-query")
        .header("authorization", "Bearer private-token")
        .body(())
        .unwrap();
    assert_eq!(client.send(get, b"").await.unwrap().status, 200);
    until(|| pulse.snapshot().records.len() == 1).await;
    let snapshot = pulse.snapshot();
    let record = &snapshot.records[0];
    assert_eq!(record.route.as_deref(), Some("/items/{id}"));
    assert!(record.tenant.is_some());
    assert!(record.in_flight.is_some());
    let admission = record
        .spans
        .iter()
        .find(|span| span.kind == SpanKind::Admission)
        .unwrap();
    assert!(
        record
            .spans
            .iter()
            .any(|span| span.kind == SpanKind::Security && span.parent == Some(admission.id))
    );
    assert!(!format!("{record:?}").contains("private-"));

    let mut stream = client
        .open(request("GET", "/wait").body(()).unwrap())
        .await
        .unwrap();
    stream.finish().await.unwrap();
    gate.wait_started(1).await;
    assert_eq!(client.get("/absent").await.unwrap().status, 503);
    stream.stop_sending(Code::H3_REQUEST_CANCELLED);
    until(|| pulse.snapshot().records.len() == 3).await;
    let snapshot = pulse.snapshot();
    assert!(snapshot.records.iter().any(|record| {
        record.outcome == Outcome::Overload
            && record
                .events
                .iter()
                .any(|event| event.kind == EventKind::Overload)
    }));
    assert!(snapshot.records.iter().any(|record| {
        record.outcome == Outcome::Cancelled
            && record
                .events
                .iter()
                .any(|event| event.kind == EventKind::Cancel)
    }));

    assert_eq!(client.get("/wait").await.unwrap().status, 504);
    until(|| pulse.snapshot().records.len() == 4).await;
    let snapshot = pulse.snapshot();
    let record = &snapshot.records[3];
    assert_eq!(record.outcome, Outcome::Deadline);
    assert_eq!(record.status, Some(504));
    assert!(
        record
            .events
            .iter()
            .any(|event| event.kind == EventKind::Deadline)
    );
}

#[tokio::test]
async fn an_answer_to_head_has_no_body() {
    // HEAD on a GET route is answered by that route (200), and the transport drops the body.
    let server = serve(vec![ping()], Limits::default());
    let client = Client::connect(&server).await;
    let head = request("HEAD", "/ping").body(()).unwrap();
    let answered = client.send(head, b"").await.unwrap();
    assert_eq!(answered.status, StatusCode::OK);
    assert!(answered.body.is_empty());
    // A method that no route serves is still refused with 405.
    let put = request("PUT", "/ping").body(()).unwrap();
    assert_eq!(client.send(put, b"").await.unwrap().status, 405);
}

#[tokio::test]
async fn bodies_follow_the_rules() {
    let server = serve(vec![ping(), upload()], short(|l| l.max_body_bytes = 8));
    let client = Client::connect(&server).await;
    let post = |length: Option<&str>| {
        let mut post = request("POST", "/upload");
        if let Some(length) = length {
            post = post.header("content-length", length);
        }
        post.body(()).unwrap()
    };
    let ok = client.send(post(Some("8")), b"12345678").await.unwrap();
    assert_eq!((ok.status, &ok.body[..]), (StatusCode::OK, &b"8"[..]));
    assert_eq!(ok.headers["content-type"], "application/json");
    let empty = client.send(post(None), b"").await.unwrap();
    assert_eq!(&empty.body[..], b"0");

    for (length, body, status) in [
        (None, &b"123456789"[..], 413),
        (Some("9"), b"123456789", 413),
        (Some("3"), b"12", 400),
        (Some("2"), b"123", 400),
        (Some("+2"), b"12", 400),
        (Some("x"), b"", 400),
    ] {
        let refused = client.send(post(length), body).await.unwrap();
        assert_eq!(refused.status, status, "{length:?} {body:?}");
        let code = if status == 413 {
            "E_TOO_LARGE"
        } else {
            "E_BAD_REQUEST"
        };
        assert!(has_code(&refused.body, code), "{refused:?}");
    }
    let get = request("GET", "/ping").body(()).unwrap();
    assert_eq!(client.send(get, b"x").await.unwrap().status, 400);
    // The connection survives every refusal.
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

/// RFC 9114, section 4.2: fields about one connection make a request malformed.
#[tokio::test]
async fn a_field_about_the_connection_is_refused() {
    let server = serve(vec![ping()], Limits::default());
    let client = Client::connect(&server).await;
    for (name, value, status) in [
        ("connection", "close", 400),
        ("connection", "x-forwarded-for", 400),
        ("keep-alive", "timeout=5", 400),
        ("proxy-connection", "keep-alive", 400),
        ("transfer-encoding", "chunked", 400),
        ("upgrade", "websocket", 400),
        ("te", "gzip", 400),
        ("te", "trailers", 200),
    ] {
        let get = request("GET", "/ping").header(name, value).body(()).unwrap();
        let got = client.send(get, b"").await.unwrap();
        assert_eq!(got.status, status, "{name}: {value}");
    }
}

#[tokio::test]
async fn oversized_headers_get_431() {
    let server = serve(vec![ping()], Limits::default());
    let client = Client::connect(&server).await;
    // The client learns the server's limit from its settings and refuses to
    // send more. Until then it sends, so either side may say no.
    let big = request("GET", "/ping")
        .header("x-big", "a".repeat(17 * 1024))
        .body(())
        .unwrap();
    match client.send(big, b"").await {
        Ok(refused) => assert_eq!(refused.status, 431),
        Err(e) => assert!(format!("{e:?}").contains("HeaderTooBig"), "{e:?}"),
    }
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

#[tokio::test]
async fn a_huge_declared_head_is_stopped_early() {
    let server = serve(vec![ping()], Limits::default());
    let client = Client::connect(&server).await;
    let (mut send, _recv) = client.conn.open_bi().await.unwrap();
    // A HEADERS frame (type 1) that says it is 1 MiB long. h3 would keep
    // reading until all of it is in memory.
    send.write_all(&[0x01, 0x80, 0x10, 0x00, 0x00])
        .await
        .unwrap();
    let junk = vec![0; 16 * 1024];
    let sent = tokio::time::timeout(Duration::from_secs(5), async {
        for _ in 0..32 {
            send.write_all(&junk).await?;
        }
        Ok::<_, quinn::WriteError>(())
    })
    .await;
    assert!(
        matches!(sent, Ok(Err(quinn::WriteError::Stopped(_)))),
        "{sent:?}"
    );
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

#[tokio::test]
async fn overload_is_shed_and_recovers() {
    let gate = Gate::new();
    let live = Route::new(Method::GET, "/live", |_, _| Reply::Now(text("1"))).essential(true);
    let routes = vec![ping(), gate.route(), live];
    let server = serve(routes, short(|l| l.max_inflight = 2));
    let client = Arc::new(Client::connect(&server).await);
    let waiting: Vec<_> = (0..2)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.get("/wait").await.unwrap() })
        })
        .collect();
    gate.wait_started(2).await;
    for _ in 0..20 {
        let shed = client.get("/ping").await.unwrap();
        assert_eq!(shed.status, 503);
        assert_eq!(shed.headers["retry-after"], "1");
        assert!(has_code(&shed.body, "E_OVERLOAD"));
    }
    // An essential route has a few places more, but no unlimited number.
    assert_eq!(client.get("/live").await.unwrap().status, 503);
    gate.open.add_permits(2);
    for task in waiting {
        assert_eq!(&soon(task).await.unwrap().body[..], b"\"done\"");
    }
    until(|| server.running.stats().in_flight == 0).await;
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
    assert_eq!(
        server.running.stats(),
        Stats {
            in_flight: 0,
            served: 3,
            shed: 21,
            cancelled: 0,
            refused_connections: 0
        }
    );
}

#[tokio::test]
async fn a_cancelled_request_stops_its_handler() {
    let gate = Gate::new();
    let server = serve(vec![ping(), gate.route()], Limits::default());
    let client = Client::connect(&server).await;
    let wait = || request("GET", "/wait").body(()).unwrap();
    let mut stream = client.open(wait()).await.unwrap();
    stream.finish().await.unwrap();
    gate.wait_started(1).await;
    stream.stop_sending(Code::H3_REQUEST_CANCELLED);
    until(|| gate.dropped.load(SeqCst) == 1).await;
    // Only that request ended. The connection still works.
    assert_eq!(client.get("/ping").await.unwrap().status, 200);

    let mut stream = client.open(wait()).await.unwrap();
    stream.finish().await.unwrap();
    gate.wait_started(2).await;
    client.conn.close(0u32.into(), b"bye");
    until(|| gate.dropped.load(SeqCst) == 2).await;
    until(|| server.running.stats().in_flight == 0).await;
    let stats = server.running.stats();
    assert_eq!((stats.served, stats.cancelled), (1, 2));
}

#[tokio::test]
async fn a_body_in_many_parts_keeps_its_order() {
    let echo = Route::new(Method::POST, "/echo", |_, body: Bytes| {
        Reply::Now(Response::json(body.to_vec()))
    });
    let server = serve(vec![echo], Limits::default());
    let client = Client::connect(&server).await;
    for parts in [1usize, 2, 3, 40] {
        let mut stream = client
            .open(request("POST", "/echo").body(()).unwrap())
            .await
            .unwrap();
        let mut sent = Vec::new();
        for n in 0..parts {
            // Parts of other lengths, the first one empty.
            let part: Vec<u8> = (0..n * 97).map(|i| (i + n) as u8).collect();
            sent.extend_from_slice(&part);
            stream.send_data(Bytes::from(part)).await.unwrap();
        }
        stream.finish().await.unwrap();
        let got = soon(answer(&mut stream)).await.unwrap();
        assert_eq!(got.status, 200);
        assert!(got.body[..] == sent[..], "{parts} parts");
    }
}

#[tokio::test]
async fn empty_parts_and_trailers_do_not_change_a_body() {
    let echo = Route::new(Method::POST, "/echo", |_, body: Bytes| {
        Reply::Now(Response::json(body.to_vec()))
    });
    let server = serve(vec![echo], Limits::default());
    let client = Client::connect(&server).await;
    let trailers = || {
        HeaderMap::from_iter([(
            HeaderName::from_static("x-sum"),
            HeaderValue::from_static("1"),
        )])
    };
    for (parts, with_trailers, status, body) in [
        (vec!["", "", "a", "", "b", "", ""], false, 200, "ab"),
        (vec!["", ""], false, 200, ""),
        (vec!["a", "b"], true, 200, "ab"),
        // Nobody can tell this from data after the trailers.
        (vec!["a", "", "b"], true, 400, ""),
        (vec![""; 1000], false, 200, ""),
        (vec![""; 1001], false, 400, ""),
    ] {
        let mut stream = client
            .open(request("POST", "/echo").body(()).unwrap())
            .await
            .unwrap();
        for part in &parts {
            // A refusal may come before the last part is sent.
            let _ = stream.send_data(Bytes::from_static(part.as_bytes())).await;
        }
        if with_trailers {
            let _ = stream.send_trailers(trailers()).await;
        }
        let _ = stream.finish().await;
        let got = soon(answer(&mut stream)).await.unwrap();
        assert_eq!(got.status, status, "{} parts", parts.len());
        if status == 200 {
            assert_eq!(&got.body[..], body.as_bytes());
        }
    }
}

/// One HTTP/3 frame. Every length here fits in one byte.
fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 64);
    [&[kind, payload.len() as u8], payload].concat()
}

/// The head of `POST /echo`, with the fixed table of QPACK only.
fn echo_head() -> Vec<u8> {
    let mut fields = vec![0, 0, 0xd4, 0xd7]; // POST, https
    for (name, value) in [(0x51, "/echo"), (0x50, "localhost")] {
        fields.extend([name, value.len() as u8]);
        fields.extend(value.as_bytes());
    }
    frame(1, &fields)
}

/// Sends these bytes as one request and returns the body of a 200.
async fn raw(client: &Client, writes: &[&[u8]], reset: bool) -> Option<Vec<u8>> {
    let (mut send, mut recv) = client.conn.open_bi().await.ok()?;
    for (n, part) in writes.iter().enumerate() {
        if n > 0 {
            // So that the server gets the parts apart.
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        send.write_all(part).await.ok()?;
    }
    if reset {
        send.reset(0x10cu32.into()).ok()?;
    } else {
        send.finish().ok()?;
    }
    let got = soon(recv.read_to_end(4096)).await.ok()?;
    let mut rest = &got[..];
    let (mut good, mut body) = (false, Vec::new());
    while let [kind, size, more @ ..] = rest {
        let (payload, next) = more.split_at(usize::from(*size));
        match kind {
            1 => good = payload[2] == 0xd9, // 200 in the fixed table
            0 => body.extend(payload),
            _ => {}
        }
        rest = next;
    }
    good.then_some(body)
}

#[tokio::test]
async fn a_body_is_whole_or_refused_wherever_the_bytes_are_cut() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let echo = Route::new(Method::POST, "/echo", move |_, body: Bytes| {
        count.fetch_add(1, SeqCst);
        Reply::Now(Response::json(body.to_vec()))
    });
    let server = serve(vec![echo], Limits::default());
    // Frame 0x21 is unknown on purpose and must be skipped.
    let frames = [
        (echo_head(), ""),
        (frame(0, b""), ""),
        (frame(0, b"abc"), "abc"),
        (frame(0, b""), ""),
        (frame(0x21, b"??"), ""),
        (frame(0, b"defg"), "defg"),
        (frame(0, b""), ""),
    ];
    let all: Vec<u8> = frames.iter().flat_map(|(bytes, _)| bytes.clone()).collect();
    // The body when the client ends the stream after this many bytes.
    let mut whole = std::collections::HashMap::new();
    let (mut at, mut body) = (0, String::new());
    for (bytes, text) in &frames {
        at += bytes.len();
        body += text;
        whole.insert(at, body.clone().into_bytes());
    }
    let mut good = 0;
    for cut in 0..=all.len() {
        let wanted = whole.get(&cut);
        // A cut inside a frame may close the connection, so each has its own.
        let client = Client::connect(&server).await;
        assert_eq!(
            raw(&client, &[&all[..cut]], false).await.as_ref(),
            wanted,
            "ends at {cut}"
        );
        good += usize::from(wanted.is_some());
        assert_eq!(
            raw(&client, &[&all[..cut]], true).await,
            None,
            "reset at {cut}"
        );
        // The same bytes in two parts.
        let client = Client::connect(&server).await;
        let parts = [&all[..cut], &all[cut..]];
        assert_eq!(
            raw(&client, &parts, false).await.unwrap(),
            b"abcdefg",
            "split at {cut}"
        );
        good += 1;
    }
    let client = Client::connect(&server).await;
    let bytes: Vec<&[u8]> = all.chunks(1).collect();
    assert_eq!(raw(&client, &bytes, false).await.unwrap(), b"abcdefg");
    assert_eq!(
        calls.load(SeqCst),
        good + 1,
        "a cut body reached the handler"
    );
    until(|| server.running.stats().in_flight == 0).await;
}

#[tokio::test]
async fn deadlines_end_slow_handlers_and_slow_clients() {
    let gate = Gate::new();
    let server = serve(
        vec![ping(), upload(), gate.route()],
        short(|l| l.request_deadline = Duration::from_millis(200)),
    );
    let client = Client::connect(&server).await;
    assert_eq!(client.get("/wait").await.unwrap().status, 504);
    until(|| gate.dropped.load(SeqCst) == 1).await;

    // The client promises a body and never finishes it.
    let mut stream = client
        .open(request("POST", "/upload").body(()).unwrap())
        .await
        .unwrap();
    stream.send_data(Bytes::from_static(b"1")).await.unwrap();
    let slow = soon(answer(&mut stream)).await.unwrap();
    assert_eq!(slow.status, 408);
    until(|| server.running.stats().in_flight == 0).await;
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

#[tokio::test]
async fn a_panic_becomes_500_and_the_server_lives() {
    let server = serve(
        vec![
            ping(),
            Route::new(Method::GET, "/now", |_, _| panic!("planted")),
            Route::new(Method::GET, "/later", |_, _| {
                Reply::Later(Box::pin(async { panic!("planted") }))
            }),
        ],
        Limits::default(),
    );
    let client = Client::connect(&server).await;
    for path in ["/now", "/later"] {
        assert_eq!(client.get(path).await.unwrap().status, 500, "{path}");
    }
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

#[tokio::test]
async fn graceful_stop_finishes_running_requests() {
    let gate = Gate::new();
    let mut server = serve(vec![ping(), gate.route()], Limits::default());
    let client = Arc::new(Client::connect(&server).await);
    // An idle second connection must not hold up the stop.
    let idle = Client::connect(&server).await;
    assert_eq!(idle.get("/ping").await.unwrap().status, 200);
    let running = {
        let client = client.clone();
        tokio::spawn(async move { client.get("/wait").await.unwrap() })
    };
    gate.wait_started(1).await;
    server.running.stop();
    let refused = soon(Client::connect_to(server.running.addr(), &server.cert)).await;
    assert!(refused.is_err(), "no new connections while draining");
    // The idle connection ends first. The busy one must outlive it.
    soon(idle.conn.closed()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.running.stats().in_flight, 1);
    assert!(client.conn.close_reason().is_none());
    gate.open.add_permits(1);
    let done = soon(running).await.unwrap();
    assert_eq!(
        (done.status, &done.body[..]),
        (StatusCode::OK, &b"\"done\""[..])
    );
    let report = soon(server.running.finished()).await.unwrap();
    assert_eq!(report.cut_off, 0);
    assert!(client.get("/ping").await.is_err());
}

#[tokio::test]
async fn a_stuck_request_is_cut_off() {
    for second_signal in [false, true] {
        let gate = Gate::new();
        let drain = Duration::from_millis(if second_signal { 60_000 } else { 200 });
        let mut server = serve(vec![gate.route()], short(|l| l.drain = drain));
        let client = Client::connect(&server).await;
        let mut stream = client
            .open(request("GET", "/wait").body(()).unwrap())
            .await
            .unwrap();
        stream.finish().await.unwrap();
        gate.wait_started(1).await;
        server.running.stop();
        if second_signal {
            server.running.stop();
        }
        let report = soon(server.running.finished()).await.unwrap();
        assert_eq!(report.cut_off, 1, "second signal: {second_signal}");
        assert_eq!(gate.dropped.load(SeqCst), 1);
        assert!(soon(answer(&mut stream)).await.is_err());
    }
}

#[tokio::test]
async fn a_connection_without_requests_is_closed_even_when_it_pings() {
    let server = serve(
        vec![ping()],
        short(|l| l.idle_timeout = Duration::from_millis(500)),
    );
    let client = Client::connect_pinging(
        server.running.addr(),
        &server.cert,
        Some(Duration::from_millis(100)),
    )
    .await
    .unwrap();
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
    let closed = tokio::time::timeout(Duration::from_secs(5), client.conn.closed()).await;
    assert!(closed.is_ok(), "an idle connection must not stay open");
}

#[tokio::test]
async fn extra_connections_are_refused() {
    let server = serve(vec![ping()], short(|l| l.max_connections = 2));
    // The second one also goes through address validation (Retry).
    let first = Client::connect(&server).await;
    let second = Client::connect(&server).await;
    assert!(
        Client::connect_to(server.running.addr(), &server.cert)
            .await
            .is_err()
    );
    assert_eq!(server.running.stats().refused_connections, 1);
    for client in [&first, &second] {
        assert_eq!(client.get("/ping").await.unwrap().status, 200);
    }
    first.conn.close(0u32.into(), b"");
    soon(async {
        while Client::connect_to(server.running.addr(), &server.cert)
            .await
            .is_err()
        {}
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenants_never_mix_under_load() {
    let tokens: Vec<_> = (0..10).map(|n| format!("token-{n}")).collect();
    let pairs: Vec<_> = tokens
        .iter()
        .zip(0..)
        .map(|(token, tenant)| (token.as_str(), Caller { id: tenant, tenant }))
        .collect();
    let whoami = Route::new(Method::GET, "/whoami", |call, _| {
        Reply::Later(Box::pin(async move {
            tokio::task::yield_now().await;
            text(call.caller.unwrap().tenant.to_string())
        }))
    })
    .bearer(Arc::new(StaticTokens::new(&pairs)));
    let server = serve(vec![whoami], Limits::default());
    let clients = [
        Arc::new(Client::connect(&server).await),
        Arc::new(Client::connect(&server).await),
    ];
    let tasks: Vec<_> = (0..50)
        .map(|worker| {
            let client = clients[worker % 2].clone();
            tokio::spawn(async move {
                for i in 0..20 {
                    let tenant = (worker + i) % 10;
                    let ask = request("GET", "/whoami")
                        .header("authorization", format!("Bearer token-{tenant}"))
                        .body(())
                        .unwrap();
                    let got = client.send(ask, b"").await.unwrap();
                    assert_eq!(got.body, tenant.to_string());
                }
            })
        })
        .collect();
    for task in tasks {
        soon(task).await.unwrap();
    }
    until(|| server.running.stats().served == 1_000).await;
}

#[tokio::test]
async fn loss_and_reordering_do_not_change_answers() {
    let server = serve(vec![upload()], Limits::default());
    let relay = Relay::start(server.running.addr(), 5, 10).await;
    let client = soon(Client::connect_to(relay.addr, &server.cert))
        .await
        .unwrap();
    static BODY: [u8; 5_000] = [7; 5_000];
    for n in 0..200 {
        let size = n * 25;
        let post = request("POST", "/upload").body(()).unwrap();
        let got = soon(client.send(post, &BODY[..size])).await.unwrap();
        assert_eq!(got.body, size.to_string());
    }
    assert!(relay.dropped.load(SeqCst) > 10);
    assert!(relay.reordered.load(SeqCst) > 10);
}

#[tokio::test]
async fn blocked_udp_fails_clearly() {
    let server = serve(vec![ping()], Limits::default());
    let addr = server.running.addr();
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "there is no TCP fallback"
    );
    let relay = Relay::start(addr, 0, 0).await;
    let client = Client::connect_to(relay.addr, &server.cert).await.unwrap();
    assert_eq!(client.get("/ping").await.unwrap().status, 200);

    relay.blocked.store(true, SeqCst);
    let start = Instant::now();
    assert!(soon(client.get("/ping")).await.is_err());
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(
        client.conn.close_reason(),
        Some(quinn::ConnectionError::TimedOut)
    );
    let blocked = soon(Client::connect_to(relay.addr, &server.cert)).await;
    assert_eq!(blocked.err(), Some(quinn::ConnectionError::TimedOut));
}

#[tokio::test]
async fn a_used_port_is_reported() {
    let server = serve(vec![ping()], Limits::default());
    let addr = server.running.addr();
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = v2_transport::Tls::new(
        vec![made.cert.der().clone()],
        made.signing_key.serialize_der().try_into().unwrap(),
    );
    let app = Arc::new(v2_runtime::App::new(vec![ping()]).unwrap());
    let error = v2_transport::Transport::serve(
        v2_transport::Http3 {
            listen: v2_transport::Listen::On(addr),
            tls,
            limits: Limits::default(),
        },
        app,
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    assert!(error.to_string().contains(&addr.to_string()), "{error}");
}

#[tokio::test]
async fn dropping_the_handle_drains() {
    let gate = Gate::new();
    let server = serve(vec![gate.route()], Limits::default());
    let client = Arc::new(Client::connect(&server).await);
    let got = Arc::new(AtomicBool::new(false));
    let task = {
        let (client, got) = (client.clone(), got.clone());
        tokio::spawn(async move {
            got.store(client.get("/wait").await.is_ok(), SeqCst);
        })
    };
    gate.wait_started(1).await;
    drop(server);
    tokio::time::sleep(Duration::from_millis(50)).await;
    gate.open.add_permits(1);
    soon(task).await.unwrap();
    assert!(got.load(SeqCst), "the running request was answered");
}

/// `/feed` sends what the test puts into the channel. The closed channel
/// shows that the server has dropped the source.
fn feed(method: Method) -> (Route, mpsc::UnboundedSender<Result<Bytes, Broken>>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let receiver = Mutex::new(Some(receiver));
    let route = Route::new(method, "/feed", move |_, _| {
        let mut receiver = receiver.lock().unwrap().take().unwrap();
        let parts = Parts::new(Bytes::from_static(b"~"), move |cx| receiver.poll_recv(cx));
        Reply::Now(Response::empty(StatusCode::OK).parts(parts))
    });
    (route, sender)
}

#[tokio::test]
async fn parts_arrive_one_by_one_and_end() {
    let (route, sender) = feed(Method::GET);
    let server = serve(vec![route], Limits::default());
    let client = Client::connect(&server).await;
    let mut stream = client
        .open(request("GET", "/feed").body(()).unwrap())
        .await
        .unwrap();
    stream.finish().await.unwrap();
    assert_eq!(soon(stream.recv_response()).await.unwrap().status(), 200);
    for part in ["one", "two"] {
        sender.send(Ok(Bytes::from(part))).unwrap();
        let mut got = soon(stream.recv_data()).await.unwrap().unwrap();
        assert_eq!(got.copy_to_bytes(got.remaining()), part);
    }
    drop(sender);
    assert!(soon(stream.recv_data()).await.unwrap().is_none());
    until(|| server.running.stats().served == 1).await;
}

#[tokio::test]
async fn a_client_can_leave_one_stream_and_stay_connected() {
    let (route, sender) = feed(Method::GET);
    let server = serve(vec![ping(), route], Limits::default());
    let client = Client::connect(&server).await;
    let mut stream = client
        .open(request("GET", "/feed").body(()).unwrap())
        .await
        .unwrap();
    stream.finish().await.unwrap();
    soon(stream.recv_response()).await.unwrap();
    // Nothing is sent, so only the reset itself can tell the server.
    stream.stop_sending(Code::H3_REQUEST_CANCELLED);
    soon(sender.closed()).await;
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
    let stats = server.running.stats();
    assert_eq!((stats.served, stats.cancelled), (1, 1));
}

#[tokio::test]
async fn a_client_that_never_reads_is_cut_off() {
    let (route, sender) = feed(Method::GET);
    let limits = short(|l| l.write_timeout = Duration::from_millis(200));
    let server = serve(vec![ping(), route], limits);
    let client = Client::connect(&server).await;
    let mut stream = client
        .open(request("GET", "/feed").body(()).unwrap())
        .await
        .unwrap();
    stream.finish().await.unwrap();
    // More than all QUIC windows together.
    for _ in 0..64 {
        sender.send(Ok(Bytes::from(vec![b'x'; 1 << 20]))).unwrap();
    }
    soon(sender.closed()).await;
    assert_eq!(client.get("/ping").await.unwrap().status, 200);
}

#[tokio::test]
async fn a_broken_source_never_looks_complete() {
    let (route, sender) = feed(Method::GET);
    let server = serve(vec![route], Limits::default());
    let client = Client::connect(&server).await;
    sender.send(Ok(Bytes::from_static(b"half"))).unwrap();
    sender.send(Err(Broken)).unwrap();
    assert!(soon(client.get("/feed")).await.is_err());
    until(|| server.running.stats().cancelled == 1).await;
}

#[tokio::test]
async fn head_of_a_stream_has_no_body_and_stops_the_source() {
    let (route, sender) = feed(Method::HEAD);
    let server = serve(vec![route], Limits::default());
    let client = Client::connect(&server).await;
    sender.send(Ok(Bytes::from_static(b"body"))).unwrap();
    let head = request("HEAD", "/feed").body(()).unwrap();
    let answer = soon(client.send(head, b"")).await.unwrap();
    assert_eq!((answer.status, answer.body.len()), (StatusCode::OK, 0));
    soon(sender.closed()).await;
}

/// A handler that can finish 800 requests per second and not more. `offered`
/// clients send one request after the other for two seconds. Returns the number
/// of good answers, their slowest one percent, how many were refused, and the
/// slowest answer of an essential route.
async fn overload(limits: Limits, offered: usize) -> (usize, Duration, usize, Duration) {
    let workers = Arc::new(Semaphore::new(8));
    let work = Route::new(Method::GET, "/work", move |_, _| {
        let workers = workers.clone();
        Reply::Later(Box::pin(async move {
            let _worker = workers.acquire().await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            text("1")
        }))
    });
    let health = Route::new(Method::GET, "/health", |_, _| Reply::Now(text("1"))).essential(true);
    let server = serve(vec![work, health], limits);
    let mut connections = Vec::new();
    for _ in 0..offered.div_ceil(50) {
        connections.push(Arc::new(Client::connect(&server).await));
    }
    let end = Instant::now() + Duration::from_secs(2);
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..offered {
        let client = connections[i % connections.len()].clone();
        tasks.spawn(async move {
            let (mut good, mut refused) = (Vec::new(), 0);
            while Instant::now() < end {
                let began = Instant::now();
                match client.get("/work").await.unwrap().status.as_u16() {
                    200 => good.push(began.elapsed()),
                    503 => {
                        refused += 1;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    other => panic!("status {other}"),
                }
            }
            (good, refused)
        });
    }
    let mut health = Duration::ZERO;
    while Instant::now() < end {
        let began = Instant::now();
        let status = connections[0].get("/health").await.unwrap().status;
        assert_eq!(status, 200);
        health = health.max(began.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (mut good, mut refused) = (Vec::new(), 0);
    while let Some(done) = tasks.join_next().await {
        let (times, no) = done.unwrap();
        good.extend(times);
        refused += no;
    }
    good.sort();
    let slowest = good[good.len() * 99 / 100];
    println!(
        "{offered} clients: {} good, p99 {slowest:?}, {refused} refused, health {health:?}",
        good.len()
    );
    (good.len(), slowest, refused, health)
}

#[tokio::test]
async fn overload_costs_the_refused_requests_and_nobody_else() {
    let limits = || short(|l| l.max_inflight = 32);
    // Other programs on this machine can only make the numbers worse. So the
    // best of three tries counts.
    let mut tries = Vec::new();
    for _ in 0..3 {
        let (normal, _, refused, _) = overload(limits(), 24).await;
        assert_eq!(refused, 0);
        // More than three times as many clients as the server has places for.
        // Not many more: this build is not optimised and has one thread, and
        // 400 clients fill it with refusals alone. Then this measures the
        // processor and not the limits.
        let (good, slowest, refused, health) = overload(limits(), 120).await;
        assert!(refused > 0);
        // At most 30 requests are inside, and 8 of them finish every 10 ms.
        let in_time = slowest < Duration::from_millis(200) && health < Duration::from_millis(500);
        if good * 10 > normal * 8 && in_time {
            return;
        }
        tries.push(format!(
            "{good} of {normal}, slowest {slowest:?}, health {health:?}"
        ));
    }
    panic!("under overload: {tries:?}");
}

#[tokio::test]
async fn http3_and_tcp_share_one_port() {
    let identity = Identity::new();
    let http3 = |listen| v2_transport::Http3 {
        listen,
        tls: v2_transport::Tls::new(vec![identity.cert.clone()], identity.key.clone_key()),
        limits: Limits::default(),
    };
    let app: Arc<App> = Arc::new(App::new(vec![ping()]).unwrap());
    let any = Listen::On(LOOPBACK.parse().unwrap());
    let (running, tcp) =
        v2_transport::serve_both(http3(any), app.clone(), v2_transport::TcpPort::Same)
            .await
            .unwrap();
    let tcp = tcp.expect("a TCP listener");
    assert_eq!(tcp.local_addr().unwrap(), running.addr());

    let any = Listen::On(LOOPBACK.parse().unwrap());
    let (_alone, none) =
        v2_transport::serve_both(http3(any), app.clone(), v2_transport::TcpPort::Off)
            .await
            .unwrap();
    assert!(none.is_none());

    // A port that was asked for is not changed when its TCP side is taken.
    let taken = std::net::TcpListener::bind(LOOPBACK).unwrap();
    let asked = Listen::On(taken.local_addr().unwrap());
    let refused = v2_transport::serve_both(http3(asked), app, v2_transport::TcpPort::Same).await;
    assert_eq!(
        refused.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::AddrInUse)
    );
}

#[tokio::test]
async fn connections_are_limited_per_address() {
    let server = serve(vec![ping()], short(|l| l.tcp_connections_per_address = 2));
    // The test clients all come from one address.
    let first = Client::connect(&server).await;
    let second = Client::connect(&server).await;
    assert!(
        Client::connect_to(server.running.addr(), &server.cert)
            .await
            .is_err()
    );
    assert_eq!(server.running.stats().refused_connections, 1);
    for client in [&first, &second] {
        assert_eq!(client.get("/ping").await.unwrap().status, 200);
    }
}

/// The access of a caller ends while an answer is sent: it is broken off, and the source
/// is dropped. A token that only ran out lets it go on.
#[tokio::test]
async fn an_answer_ends_with_the_access_of_its_caller() {
    use v2_security::{Identity as Caller, IdentityAuthenticator, Refusal};

    struct Says(Arc<Mutex<Option<Refusal>>>);
    impl IdentityAuthenticator for Says {
        fn verify(&self, _: &[u8]) -> Result<Arc<Caller>, Refusal> {
            match *self.0.lock().unwrap() {
                None => Ok(Arc::new(Caller::new("t".into(), "u".into(), Vec::new(), None))),
                Some(refusal) => Err(refusal),
            }
        }
    }

    for (refusal, ends) in [(Refusal::Unknown, true), (Refusal::RanOut, false)] {
        let says = Arc::new(Mutex::new(None));
        let (route, sender) = feed(Method::GET);
        let server = serve(vec![route.identity_bearer(Arc::new(Says(says.clone())))], Limits::default());
        // The client would leave after 2 s without a word.
        let ping = Some(Duration::from_secs(1));
        let client = Client::connect_pinging(server.running.addr(), &server.cert, ping).await.unwrap();
        let head = request("GET", "/feed").header("authorization", "Bearer t").body(()).unwrap();
        let mut stream = client.open(head).await.unwrap();
        stream.finish().await.unwrap();
        assert_eq!(soon(stream.recv_response()).await.unwrap().status(), 200);
        *says.lock().unwrap() = Some(refusal);
        let started = Instant::now();
        let cut = tokio::time::timeout(Duration::from_secs(7), sender.closed()).await.is_ok();
        assert!(started.elapsed() > Duration::from_secs(4), "{refusal:?}: not by the check");
        assert_eq!(cut, ends, "{refusal:?}");
        if ends {
            // Signs of life may come first, and never a normal end.
            while let Ok(part) = soon(stream.recv_data()).await {
                assert!(part.is_some(), "it looks complete");
            }
        } else {
            sender.send(Ok(Bytes::from_static(b"more"))).unwrap();
            let mut got = soon(stream.recv_data()).await.unwrap().unwrap();
            assert_eq!(got.copy_to_bytes(got.remaining()), "more");
        }
    }
}
