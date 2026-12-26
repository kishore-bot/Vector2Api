//! `[pulse] trust`: whose `traceparent` is believed. Needs no server.

use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Method};
use v2_core::pulse::{Outcome, Pulse};
use v2_core::Response;
use v2_runtime::{App, Head, Reply, Route, Service};
use v2_security::{Network, Proxies};

#[test]
fn only_a_trusted_socket_peer_sets_the_parent() {
    let route = Route::new(Method::GET, "/a", |_, _| Reply::Now(Response::json(b"1".to_vec())));
    let pulse = Arc::new(Pulse::new(4, 1, Duration::MAX).expect("size"));
    let trusted = vec![Network::parse("10.0.0.0/8").expect("block")];
    let app = App::new(vec![route])
        .expect("routes")
        .with_pulse(pulse.clone())
        .with_pulse_trust(Proxies::new(trusted, "forwarded").expect("list"));
    let mut headers = HeaderMap::new();
    let parent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    headers.insert("traceparent", parent.parse().expect("value"));
    // A forwarded header must not make a stranger trusted.
    headers.insert("x-forwarded-for", "10.0.0.1".parse().expect("value"));
    for peer in ["10.1.2.3", "192.0.2.7"] {
        let head = Head {
            method: &Method::GET,
            path: "/a",
            query: "",
            headers: &headers,
            peer: Some(peer.parse().expect("address")),
        };
        let request = pulse.start();
        assert!(app.admit_traced(&head, request.trace(), None).is_ok());
        request.finish(Some(200), Outcome::Completed);
    }
    let records = pulse.snapshot().records;
    assert!(records[0].parent.is_some());
    assert!(records[1].parent.is_none());
}
