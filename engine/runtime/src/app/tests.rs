//! Admission and answers of an application, without a network.

use std::sync::Mutex;

use http::header::{ALLOW, CONTENT_TYPE};
use http::{HeaderMap, StatusCode};
use v2_core::response_header;
use v2_schema::Type;

use super::*;
use crate::media::ACCEPT_QUERY;
use crate::request::BodyRule;

fn ok_route(method: Method, path: &str) -> Route {
    Route::new(method, path, |_, _| {
        Reply::Now(Response::empty(StatusCode::OK))
    })
}

fn head<'a>(method: &'a Method, path: &'a str, headers: &'a HeaderMap) -> Head<'a> {
    Head {
        method,
        path,
        query: "",
        headers,
        peer: None,
    }
}

#[test]
fn head_is_answered_by_the_get_route_only_on_a_miss() {
    let app = App::new(vec![ok_route(Method::GET, "/items/{id}")]).unwrap();
    let headers = HeaderMap::new();
    assert!(
        app.admit(&head(&Method::HEAD, "/items/7", &headers))
            .is_ok()
    );
    assert!(app.admit(&head(&Method::GET, "/items/7", &headers)).is_ok());
    let refused = app
        .admit(&head(&Method::PUT, "/items/7", &headers))
        .unwrap_err();
    assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[test]
fn head_without_a_get_route_is_refused() {
    let app = App::new(vec![ok_route(Method::POST, "/items")]).unwrap();
    let headers = HeaderMap::new();
    let refused = app
        .admit(&head(&Method::HEAD, "/items", &headers))
        .unwrap_err();
    assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
}

fn query_route(path: &str) -> Route {
    ok_route(Method::QUERY, path).json_body(Some(Type::Object(Vec::new())))
}

fn with_type(value: &'static str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(value));
    headers
}

fn accepts_query(response: &Response) -> bool {
    response
        .headers
        .iter()
        .any(|(name, value)| name == ACCEPT_QUERY && value == "\"application/json\"")
}

#[test]
fn a_query_route_takes_a_body_and_a_get_route_does_not() {
    assert_eq!(ok_route(Method::GET, "/a").body, BodyRule::Forbidden);
    assert_eq!(ok_route(Method::QUERY, "/a").body, BodyRule::Allowed);
    let app = App::new(vec![query_route("/a")]).unwrap();
    let call = app
        .admit(&head(&Method::QUERY, "/a", &with_type("application/json")))
        .unwrap();
    assert_eq!(call.body, BodyRule::Allowed);
}

#[test]
fn head_and_get_are_not_answered_by_a_query_route() {
    let app = App::new(vec![query_route("/a")]).unwrap();
    let headers = with_type("application/json");
    for method in [Method::HEAD, Method::GET] {
        let refused = app.admit(&head(&method, "/a", &headers)).unwrap_err();
        assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
        let allow = refused.headers.iter().find(|(name, _)| name == ALLOW);
        assert_eq!(allow.unwrap().1, "QUERY");
    }
}

#[test]
fn get_and_query_share_a_path() {
    let app = App::new(vec![ok_route(Method::GET, "/a"), query_route("/a")]).unwrap();
    let json = with_type("application/json");
    let get = app.admit(&head(&Method::GET, "/a", &json)).unwrap();
    let query = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
    assert_eq!((get.route, query.route), (0, 1));
    // HEAD stays with GET.
    assert_eq!(
        app.admit(&head(&Method::HEAD, "/a", &json)).unwrap().route,
        0
    );
    let refused = app.admit(&head(&Method::POST, "/a", &json)).unwrap_err();
    let allow = refused.headers.iter().find(|(name, _)| name == ALLOW);
    assert_eq!(allow.unwrap().1, "GET, QUERY");
}

#[test]
fn a_query_needs_a_json_content_type() {
    let app = App::new(vec![query_route("/a")]).unwrap();
    let missing = app
        .admit(&head(&Method::QUERY, "/a", &HeaderMap::new()))
        .unwrap_err();
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert!(accepts_query(&missing));
    let other = app
        .admit(&head(&Method::QUERY, "/a", &with_type("text/plain")))
        .unwrap_err();
    assert_eq!(other.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(accepts_query(&other));
    // A POST without a content type keeps its 415, without Accept-Query.
    let post = ok_route(Method::POST, "/b").json_body(Some(Type::Object(Vec::new())));
    let app = App::new(vec![post]).unwrap();
    let refused = app
        .admit(&head(&Method::POST, "/b", &HeaderMap::new()))
        .unwrap_err();
    assert_eq!(refused.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(!accepts_query(&refused));
}

#[test]
fn query_answers_carry_accept_query() {
    let app = App::new(vec![query_route("/a"), ok_route(Method::QUERY, "/raw")]).unwrap();
    let json = with_type("application/json");
    let call = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
    let Reply::Now(answer) = app.run(call, Bytes::from_static(b"{}")) else {
        panic!("answered at once")
    };
    assert_eq!(answer.status, StatusCode::OK);
    assert!(accepts_query(&answer));
    let call = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
    let Reply::Now(broken) = app.run(call, Bytes::from_static(b"{")) else {
        panic!("answered at once")
    };
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    assert!(accepts_query(&broken));
    // A route without a JSON body type does not say what it reads.
    let call = app.admit(&head(&Method::QUERY, "/raw", &json)).unwrap();
    let Reply::Now(raw) = app.run(call, Bytes::new()) else {
        panic!("answered at once")
    };
    assert!(!accepts_query(&raw));
}

#[test]
fn extension_methods_are_routed() {
    let propfind = Method::from_bytes(b"PROPFIND").unwrap();
    let app = App::new(vec![ok_route(propfind.clone(), "/dav")]).unwrap();
    let headers = HeaderMap::new();
    assert!(app.admit(&head(&propfind, "/dav", &headers)).is_ok());
    assert!(app.admit(&head(&Method::GET, "/dav", &headers)).is_err());
}

#[test]
fn request_parts_are_kept_only_for_routes_that_ask() {
    let mut headers = HeaderMap::new();
    headers.insert("origin", HeaderValue::from_static("https://a.example"));
    let plain = App::new(vec![ok_route(Method::POST, "/a")]).unwrap();
    let call = plain.admit(&head(&Method::POST, "/a", &headers)).unwrap();
    assert!(call.request.is_none());
    let asking = App::new(vec![ok_route(Method::POST, "/a").request(true)]).unwrap();
    let call = asking.admit(&head(&Method::POST, "/a", &headers)).unwrap();
    let raw = call.request.as_deref().unwrap();
    assert_eq!(raw.path.as_ref(), "/a");
    assert_eq!(
        raw.headers.get("origin").unwrap().to_str().unwrap(),
        "https://a.example"
    );
}

#[test]
fn run_fills_in_the_request_body() {
    let seen: Arc<Mutex<Option<Bytes>>> = Arc::default();
    let sink = seen.clone();
    let route = Route::new(Method::POST, "/a", move |call, _| {
        *sink.lock().unwrap() = call.request.map(|raw| raw.body);
        Reply::Now(Response::empty(StatusCode::OK))
    })
    .request(true);
    let app = App::new(vec![route]).unwrap();
    let headers = HeaderMap::new();
    let call = app.admit(&head(&Method::POST, "/a", &headers)).unwrap();
    let _ = app.run(call, Bytes::from_static(b"hello"));
    assert_eq!(seen.lock().unwrap().as_deref(), Some(&b"hello"[..]));
}

#[test]
fn a_fixed_route_answers_the_same_body() {
    let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("application/json"))];
    let route = Route::fixed(
        Method::GET,
        "/openapi.json",
        headers,
        Bytes::from_static(b"{}"),
    );
    assert_eq!(route.body, BodyRule::Forbidden);
    let app = App::new(vec![route]).unwrap();
    let none = HeaderMap::new();
    for _ in 0..2 {
        let mut asked = head(&Method::GET, "/openapi.json", &none);
        asked.query = "anything=1";
        let call = app.admit(&asked).unwrap();
        let Reply::Now(answer) = app.run(call, Bytes::new()) else {
            panic!("answered at once")
        };
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(&answer.body[..], b"{}");
        assert_eq!(answer.headers[0].1, "application/json");
    }
    assert!(
        app.admit(&head(&Method::HEAD, "/openapi.json", &none))
            .is_ok()
    );
}

#[test]
fn response_headers_are_checked() {
    assert!(response_header("Set-Cookie", "a=b; Path=/").is_ok());
    // A route may state the length of its body (a HEAD answer needs it).
    assert!(response_header("content-length", "3").is_ok());
    assert_eq!(
        response_header("Transfer-Encoding", "chunked").unwrap_err(),
        "is set by the engine and cannot be set by a handler"
    );
    assert!(response_header("connection", "close").is_err());
    assert!(response_header("Transfer-Encoding", "chunked").is_err());
    assert!(response_header("x-a", "one\r\ntwo").is_err());
    assert!(response_header("bad name", "x").is_err());
    assert!(response_header(":status", "200").is_err());
}
