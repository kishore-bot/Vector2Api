//! One kept request as OTLP spans: the server span and one for each step. Only
//! what a record holds: no path, query, header, body or user.

use ring::rand::{SecureRandom, SystemRandom};
use v2_observe_wire::Record;

use crate::names;
use crate::proto::Message;

const INTERNAL: u64 = 1;
const SERVER: u64 = 2;
const ERROR: u64 = 2;

/// Random bytes that are not all zero, which OTLP does not allow.
pub(crate) fn random<const N: usize>(source: &SystemRandom) -> [u8; N] {
    let mut bytes = [0; N];
    if source.fill(&mut bytes).is_err() || bytes == [0; N] {
        bytes[N - 1] = 1;
    }
    bytes
}

/// The `Span` messages of a request; the first is the server span.
pub(crate) fn spans(record: &Record, source: &SystemRandom) -> Vec<Vec<u8>> {
    let trace_id: [u8; 16] = record
        .trace_id
        .as_deref()
        .and_then(|id| id.try_into().ok())
        .unwrap_or_else(|| random(source));
    let told = record.span_id.as_deref().and_then(|id| id.try_into().ok());
    let root: [u8; 8] = told.unwrap_or_else(|| random(source));
    let start = record.ended_ns.saturating_sub(record.duration_ns);
    let ids: Vec<(u16, [u8; 8])> = record.spans.iter().map(|span| (span.id, random(source))).collect();
    let id_of = |local: Option<u16>| ids.iter().find(|(id, _)| Some(*id) == local).map(|(_, id)| *id);
    let method = record.method.as_deref().unwrap_or("_OTHER");
    let shown = if method == "_OTHER" { "HTTP" } else { method };
    let route = record.route.as_deref();
    let name = route.map_or_else(|| shown.to_owned(), |route| format!("{shown} {route}"));

    let mut server = Message::default();
    server.bytes(1, &trace_id);
    server.bytes(2, &root);
    if let Some(parent) = &record.parent_span {
        server.bytes(4, parent);
    }
    server.bytes(5, name.as_bytes());
    server.uint(6, SERVER);
    server.fixed64(7, start);
    server.fixed64(8, record.ended_ns);
    server.text(9, names::METHOD, method);
    server.text(9, names::SCHEME, "https");
    if let Some(route) = route {
        server.text(9, names::ROUTE, route);
    }
    if let Some(status) = record.status {
        server.number(9, names::STATUS, status.into());
    }
    // A 4xx is the client's fault: the server span stays without an error.
    let failed = record.status.filter(|status| *status >= 500);
    match (failed, record.outcome.as_str()) {
        (Some(status), _) => {
            server.text(9, names::ERROR_TYPE, &status.to_string());
            server.message(15, |result| result.uint(3, ERROR));
        }
        (None, outcome @ ("cancelled" | "deadline")) => server.text(9, names::ERROR_TYPE, outcome),
        _ => {}
    }
    for event in record.events.iter().filter(|event| id_of(event.parent).is_none()) {
        server.message(11, |one| {
            one.fixed64(1, start + event.at_ns);
            one.bytes(2, event.kind.as_bytes());
        });
    }

    let mut all = vec![server.0];
    for (step, (_, id)) in record.spans.iter().zip(&ids) {
        let mut child = Message::default();
        child.bytes(1, &trace_id);
        child.bytes(2, id);
        child.bytes(4, &id_of(step.parent).unwrap_or(root));
        child.bytes(5, step.kind.as_bytes());
        child.uint(6, INTERNAL);
        child.fixed64(7, start + step.start_ns);
        child.fixed64(8, start + step.start_ns + step.duration_ns);
        for event in record.events.iter().filter(|event| event.parent == Some(step.id)) {
            child.message(11, |one| {
                one.fixed64(1, start + event.at_ns);
                one.bytes(2, event.kind.as_bytes());
            });
        }
        all.push(child.0);
    }
    all
}
