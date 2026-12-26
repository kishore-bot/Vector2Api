//! CORS, the write rule, versions and compression, on an app without a network.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::header::{
    ACCESS_CONTROL_REQUEST_METHOD,
    ACCEPT_ENCODING, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL,
    CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, ETAG, ORIGIN, VARY,
};
use http::{HeaderName, HeaderValue};

use super::accept::negotiate;
use super::*;
use crate::request::Head;
use crate::route::Route;
use crate::service::{Reply, Service};

const APP: &str = "https://app.example.com";

fn headers(pairs: &[(HeaderName, &str)]) -> HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
        .collect()
}

fn found<'a>(response: &'a Response, name: &HeaderName) -> Vec<&'a str> {
    let named = response.headers.iter().filter(|(found, _)| found == name);
    named.map(|(_, value)| value.to_str().unwrap()).collect()
}

fn route(method: Method, path: &str) -> Route {
    Route::new(method, path, |_, _| Reply::Now(Response::json(b"{}".to_vec())))
}

fn cors_app() -> App {
    let app = App::new(vec![route(Method::GET, "/a"), route(Method::POST, "/a")]).unwrap();
    let rules = CorsRules {
        origins: vec![APP.into()],
        methods: app.route_methods(),
        headers: app.route_headers(),
        expose: Vec::new(),
        credentials: false,
        max_age: 600,
    };
    app.with_cors(rules).unwrap()
}

fn admit(app: &App, method: &Method, path: &str, headers: &HeaderMap) -> Result<(), Response> {
    let head = Head {
        method,
        path,
        query: "",
        headers,
        peer: None,
    };
    app.admit(&head).map(drop)
}

#[test]
fn a_preflight_is_answered_before_routing() {
    let app = cors_app();
    let asked = headers(&[
        (ORIGIN, APP),
        (ACCESS_CONTROL_REQUEST_METHOD, "QUERY"),
    ]);
    let answer = admit(&app, &Method::OPTIONS, "/no/such/path", &asked).unwrap_err();
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        found(&answer, &ACCESS_CONTROL_ALLOW_METHODS),
        ["GET, HEAD, QUERY, POST, PUT, PATCH, DELETE"]
    );
    // Without the request method it is no preflight, so the router answers.
    let plain = headers(&[(ORIGIN, APP)]);
    let answer = admit(&app, &Method::OPTIONS, "/a", &plain).unwrap_err();
    assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[test]
fn errors_get_cors_headers_too() {
    let app = cors_app();
    let sent = headers(&[(ORIGIN, APP)]);
    let mut refusal = admit(&app, &Method::GET, "/missing", &sent).unwrap_err();
    let asked = app.asked(&Method::GET, &sent).unwrap();
    assert!(app.finish(asked, &mut refusal).is_none());
    assert_eq!(found(&refusal, &ACCESS_CONTROL_ALLOW_ORIGIN), [APP]);
    assert_eq!(found(&refusal, &VARY), ["Origin"]);
}

#[test]
fn an_app_without_the_settings_asks_for_nothing() {
    let app = App::new(vec![route(Method::GET, "/a")]).unwrap();
    assert!(app.asked(&Method::GET, &headers(&[(ORIGIN, APP)])).is_none());
}

#[test]
fn a_write_with_the_session_cookie_is_refused_after_the_route_is_found() {
    let app = App::new(vec![route(Method::POST, "/a")])
        .unwrap()
        .with_write_rule(WriteRule::new("__Host-s", &[]));
    let sent = headers(&[(COOKIE, "__Host-s=1"), (ORIGIN, "https://evil.example")]);
    let answer = admit(&app, &Method::POST, "/a", &sent).unwrap_err();
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    let answer = admit(&app, &Method::POST, "/b", &sent).unwrap_err();
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
}

fn run(app: &App, path: &str) -> Response {
    let sent = HeaderMap::new();
    let head = Head {
        method: &Method::GET,
        path,
        query: "",
        headers: &sent,
        peer: None,
    };
    let call = app.admit(&head).unwrap();
    let Reply::Now(response) = app.run(call, Bytes::new()) else {
        panic!("answered at once")
    };
    response
}

#[test]
fn a_dated_version_says_so_and_a_retired_one_is_gone() {
    let app = App::new(vec![
        route(Method::GET, "/v1/a").version(Version::new(Some(0), None)),
        route(Method::GET, "/v2/a").version(Version::new(Some(0), Some(1))),
    ])
    .unwrap();
    let deprecation = HeaderName::from_static("deprecation");
    let old = run(&app, "/v1/a");
    assert_eq!(old.status, StatusCode::OK);
    assert_eq!(found(&old, &deprecation), ["@0"]);
    let retired = run(&app, "/v2/a");
    assert_eq!(retired.status, StatusCode::GONE);
    assert_eq!(found(&retired, &deprecation), ["@0"]);
    assert!(retired.body.windows(9).any(|part| part == b"E_RETIRED"));
}

#[test]
fn negotiation_follows_the_q_values() {
    let all = [Coding::Zstd, Coding::Br, Coding::Gzip];
    for (accept, coding, refused) in [
        ("gzip", Some(Coding::Gzip), false),
        ("gzip;q=0", None, false),
        ("br;q=0.5, gzip;q=0.9", Some(Coding::Gzip), false),
        ("gzip;q=abc", None, false),
        ("gzip;q=2", None, false),
        ("*;q=0.5", Some(Coding::Zstd), false),
        ("gzip, zstd", Some(Coding::Zstd), false),
        ("deflate, compress", None, false),
        ("", None, false),
        ("gzip, identity;q=0", Some(Coding::Gzip), true),
        ("*;q=0, gzip", Some(Coding::Gzip), true),
        ("*;q=0, identity", None, false),
    ] {
        let got = negotiate(&headers(&[(ACCEPT_ENCODING, accept)]), &all);
        assert_eq!((got.coding, got.identity_refused), (coding, refused), "{accept}");
    }
}

/// Halves the body, so that a test sees what was asked.
#[derive(Default)]
struct Half(Mutex<Vec<Coding>>);

impl Encoder for Half {
    fn encode(&self, coding: Coding, body: &Bytes) -> Encoded {
        self.0.lock().unwrap().push(coding);
        Encoded::Now(Some(body.slice(..body.len() / 2)))
    }
}

fn finished(method: Method, accept: &str, mut response: Response) -> Response {
    let compression = Compression::new(10, vec![Coding::Br, Coding::Gzip], Arc::new(Half::default()));
    let app = App::new(Vec::new()).unwrap().with_compression(compression);
    let asked = app.asked(&method, &headers(&[(ACCEPT_ENCODING, accept)])).unwrap();
    assert!(app.finish(asked, &mut response).is_none());
    response
}

fn json(length: usize) -> Response {
    Response::json(vec![b'a'; length])
}

#[test]
fn a_large_answer_is_compressed_with_a_weak_tag_and_no_length() {
    let tagged = json(100)
        .header(ETAG, HeaderValue::from_static("\"abc\""))
        .header(CONTENT_LENGTH, HeaderValue::from_static("100"));
    let got = finished(Method::GET, "gzip", tagged);
    assert_eq!(got.body.len(), 50);
    assert_eq!(found(&got, &CONTENT_ENCODING), ["gzip"]);
    assert_eq!(found(&got, &ETAG), ["W/\"abc\""]);
    assert_eq!(found(&got, &VARY), ["Accept-Encoding"]);
    assert!(found(&got, &CONTENT_LENGTH).is_empty());
}

#[test]
fn what_stays_as_it_is() {
    let typed = |kind: &'static str| {
        let mut response = json(100);
        response.headers = vec![(CONTENT_TYPE, HeaderValue::from_static(kind))];
        response
    };
    for response in [
        json(9),
        typed("image/png"),
        typed("video/mp4; codecs=x"),
        typed("application/pdf"),
        typed("text/event-stream"),
        typed("application/grpc+proto"),
    ] {
        let length = response.body.len();
        let got = finished(Method::GET, "gzip", response);
        assert_eq!(got.body.len(), length);
        assert_eq!(found(&got, &VARY), ["Accept-Encoding"]);
    }
    for (name, value) in [
        (CONTENT_ENCODING, "br"),
        (CACHE_CONTROL, "public, no-transform"),
    ] {
        let response = json(100).header(name, HeaderValue::from_static(value));
        let got = finished(Method::GET, "gzip", response);
        assert_eq!(got.body.len(), 100);
        assert!(found(&got, &VARY).is_empty());
    }
    assert_eq!(finished(Method::GET, "gzip", typed("image/svg+xml")).body.len(), 50);
}

#[test]
fn a_client_that_refuses_the_plain_body_gets_small_ones_compressed() {
    let got = finished(Method::GET, "gzip, identity;q=0", json(8));
    assert_eq!(got.body.len(), 4);
}

#[test]
fn head_does_no_work_and_names_no_length() {
    let got = finished(Method::HEAD, "gzip", json(100));
    assert!(got.body.is_empty());
    assert!(found(&got, &CONTENT_ENCODING).is_empty());
    assert_eq!(found(&got, &VARY), ["Accept-Encoding"]);
}

#[test]
fn head_has_the_weak_tag_of_the_get_answer() {
    let mut tagged = json(100);
    let tag = HeaderValue::from_static("\"x\"");
    tagged.headers.push((ETAG, tag));
    let got = finished(Method::HEAD, "gzip", tagged);
    assert_eq!(found(&got, &ETAG), ["W/\"x\""]);
}

#[test]
fn a_304_says_vary() {
    let got = finished(Method::GET, "br", Response::empty(StatusCode::NOT_MODIFIED));
    assert_eq!(found(&got, &VARY), ["Accept-Encoding"]);
}
