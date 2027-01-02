//! The rules of the export. Written and compiled; they need no server.

use std::time::Duration;

use ring::rand::SystemRandom;
use v2_observe_wire::{Record, Span};

use crate::queue::Queue;
use crate::run::{Shared, Verdict, backoff, verdict};
use crate::{proto, settings, traces};

fn holds(bytes: &[u8], wanted: &str) -> bool {
    bytes.windows(wanted.len()).any(|window| window == wanted.as_bytes())
}

#[test]
fn a_slow_or_dead_collector_costs_bounded_memory_and_counted_drops() {
    let mut queue = Queue::new(3);
    (0..5).for_each(|at| queue.push(vec![at]));
    assert_eq!((queue.len(), queue.dropped), (3, 2));
    let batch = queue.take(2);
    queue.push(vec![9]);
    queue.back(batch);
    assert_eq!((queue.len(), queue.dropped), (3, 3));
    assert_eq!(backoff(Duration::from_secs(5), 1), Duration::from_secs(5));
    assert_eq!(backoff(Duration::from_secs(1), 3), Duration::from_secs(8));
    assert_eq!(backoff(Duration::from_secs(1), 60), Duration::from_secs(30));
}

#[test]
fn the_retry_rules_of_otlp() {
    assert_eq!(verdict(200, None), Verdict::Sent);
    assert_eq!(verdict(400, None), Verdict::Refused);
    assert_eq!(verdict(500, None), Verdict::Refused);
    assert_eq!(verdict(503, Some("7")), Verdict::Later(Some(Duration::from_secs(7))));
    assert_eq!(verdict(429, Some("soon")), Verdict::Later(None));
}

#[test]
fn a_span_takes_the_trace_of_the_caller_and_holds_only_the_record() {
    let record = Record {
        method: Some("GET".into()),
        route: Some("/users/{id}".into()),
        status: Some(404),
        outcome: "error".into(),
        ended_ns: 2_000,
        duration_ns: 1_000,
        tenant: Some(77),
        trace_id: Some(vec![7; 16]),
        parent_span: Some(vec![8; 8]),
        spans: vec![Span { id: 1, parent: None, kind: "endpoint".into(), start_ns: 1, duration_ns: 2 }],
        ..Record::default()
    };
    let spans = traces::spans(&record, &SystemRandom::new());
    assert_eq!(spans.len(), 2);
    assert!(holds(&spans[0], "GET /users/{id}") && holds(&spans[0], "http.route"));
    assert!(spans[0].windows(16).any(|window| window == [7; 16]));
    // A 4xx is no error of a server span, and no tenant leaves the process.
    assert!(!holds(&spans[0], "error.type") && !holds(&spans[0], "tenant"));
}

#[test]
fn varints_and_nested_messages_are_written_as_protobuf_does() {
    let mut message = proto::Message::default();
    message.uint(1, 300);
    message.message(2, |inner| inner.bytes(1, b"a"));
    assert_eq!(message.0, [0x08, 0xac, 0x02, 0x12, 0x03, 0x0a, 0x01, b'a']);
}

#[test]
fn endpoint_and_headers_are_checked_and_no_value_is_shown() {
    assert!(settings::endpoint("https://collector:4318/").is_ok());
    assert!(settings::endpoint("http://127.0.0.1:4318").is_ok());
    assert!(settings::endpoint("http://[::1]:4318/v1").is_ok() && settings::endpoint("http://[::1]").is_ok());
    assert!(settings::endpoint("http://[::1]evil.test:4318").is_err());
    assert!(settings::endpoint("http://localhost.evil.test").is_err());
    assert!(settings::endpoint("http://collector:4318").is_err());
    assert!(settings::endpoint("https://user@collector").is_err());
    assert_eq!(settings::headers("A=b=c, x-y = z").expect("valid").len(), 2);
    let error = settings::headers("secret-without-name").expect_err("refused");
    assert!(!error.message().contains("secret-without-name"));
}

#[test]
fn a_partial_success_is_not_counted_as_sent() {
    // partial_success { rejected_spans: 3, error_message: "x" }
    assert_eq!(proto::rejected(&[0x0a, 0x05, 0x08, 0x03, 0x12, 0x01, b'x']), 3);
    assert_eq!(proto::rejected(&[]), 0);
    assert_eq!(proto::rejected(&[0x0a, 0x7f]), 0);
    let mut shared = Shared::new(4).expect("made");
    shared.count_accepted(10, 3);
    assert_eq!(shared.status(), [7, 3, 0, 0]);
}

#[test]
fn a_typo_in_the_section_is_refused() {
    assert!(settings::known("batch"));
    assert!(!settings::known("batchs"));
}
