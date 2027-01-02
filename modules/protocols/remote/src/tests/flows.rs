//! Flows: the frames, the table and who may open one.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{HeaderMap, HeaderValue, StatusCode};
use tokio::sync::mpsc;
use v2_transport::PEER_CERTIFICATE;

use super::peers::{Folder, claims};
use crate::check::check;
use crate::compat;
use crate::flow_table::FlowTable;
use crate::frames::{self, Frame, Frames};
use crate::listener::Shared;
use crate::pool::Peer;
use crate::serve_flow;
use crate::state::{Item, Running};
use crate::statement;

const MOST: usize = 16;

#[test]
fn an_item_the_end_and_an_error_are_three_things() {
    let mut read = Frames::default();
    read.push(&frames::item(b"1"));
    read.push(&frames::error("E_CONFLICT m:C", "no"));
    read.push(&frames::end());
    assert_eq!(read.next(MOST * 2).unwrap(), Some(Frame::Item("1".into())));
    assert_eq!(read.next(MOST * 2).unwrap(), Some(Frame::Error("E_CONFLICT m:C\nno".into())));
    assert_eq!(read.next(MOST).unwrap(), Some(Frame::End));
    assert_eq!(read.next(MOST).unwrap(), None);
}

#[test]
fn a_cut_stream_gives_no_end() {
    let whole = frames::item(b"12345");
    // In the head, in the item, and after an item without an end.
    for cut in [0, 1, 4, 5, 9, whole.len()] {
        let mut read = Frames::default();
        read.push(&whole[..cut]);
        while let Some(frame) = read.next(MOST).unwrap() {
            assert!(matches!(frame, Frame::Item(_)), "{cut}");
        }
    }
}

#[test]
fn pieces_that_arrive_byte_by_byte_make_the_same_frames() {
    let mut read = Frames::default();
    let mut found = Vec::new();
    for byte in frames::item(b"ab").iter().chain(frames::end().iter()) {
        read.push(std::slice::from_ref(byte));
        found.extend(read.next(MOST).unwrap());
    }
    assert_eq!(found, [Frame::Item("ab".into()), Frame::End]);
}

#[test]
fn a_length_that_is_too_large_and_an_unknown_kind_are_refused() {
    let mut read = Frames::default();
    read.push(&[1, 0xff, 0xff, 0xff, 0xff]);
    assert!(read.next(MOST).is_err());
    for wrong in [[9, 0, 0, 0, 0], [2, 0, 0, 0, 1]] {
        let mut read = Frames::default();
        read.push(&wrong);
        assert!(read.next(MOST).is_err());
    }
}

#[test]
fn each_peer_has_its_own_limit_and_a_place_is_free_only_after_the_answer() {
    let table = FlowTable::default();
    let frames = || mpsc::channel(1).0;
    assert!(table.open(1, "orders", 1, frames()));
    assert!(!table.open(2, "orders", 1, frames()));
    assert!(table.open(3, "billing", 1, frames()));
    assert!(table.finish(1).is_some());
    assert!(table.sender(1).is_none(), "nothing follows the last frame");
    assert!(!table.open(4, "orders", 1, frames()));
    assert!(!table.close(1), "it was ended, so nothing is cancelled");
    assert!(table.open(4, "orders", 1, frames()));
    assert!(table.close(4), "the reader left, so the method is cancelled");
}

fn headers(folder: &Folder, method: &str, permissions: &[&str]) -> HeaderMap {
    let orders = folder.identity("orders");
    let mut claims = claims("own");
    claims.permissions = permissions.iter().map(ToString::to_string).collect();
    let header = statement::make(&orders, "payments", "", method, b"{}", &claims, 5_000).unwrap();
    let mut headers = HeaderMap::new();
    let certificate = STANDARD.encode(folder.certificate("orders"));
    headers.insert(PEER_CERTIFICATE, HeaderValue::from_str(&certificate).unwrap());
    headers.insert(statement::HEADER, HeaderValue::from_str(&header).unwrap());
    headers
}

fn shared(folder: &Folder, allowed: bool) -> Shared {
    let peer = Peer::new("orders".into(), &["https://127.0.0.1:1".into()]).unwrap();
    let allowed = allowed.then(|| ("orders".to_owned(), "P".to_owned()));
    let running = Running::new(
        folder.identity("payments"),
        HashMap::from([("orders".to_owned(), Arc::new(peer))]),
        serde_json::json!({"P": {
            "price": {"writes": false, "flow": null},
            "live": {"writes": false, "flow": {"type": "integer"}},
        }}),
        String::new(),
        HashSet::from_iter(allowed),
    );
    Shared {
        running: Arc::new(OnceLock::from(running)),
        max_inflight: 1,
        max_message: 1024,
        max_flows: 1,
        flow_idle: 5,
    }
}

#[test]
fn each_path_takes_its_own_methods_and_only_from_a_service_that_may_ask() {
    let folder = Folder::new("flow-paths");
    let open = shared(&folder, true);
    let status = |shared: &Shared, method: &str, flow: bool| {
        let headers = headers(&folder, method, &[]);
        check(shared, &headers, b"{}", flow).err().map(|refused| refused.status)
    };
    assert_eq!(status(&open, "P.live", true), None);
    assert_eq!(status(&open, "P.live", false), Some(StatusCode::FORBIDDEN));
    assert_eq!(status(&open, "P.price", true), Some(StatusCode::FORBIDDEN));
    assert_eq!(status(&shared(&folder, false), "P.live", true), Some(StatusCode::FORBIDDEN));
}

#[test]
fn the_trace_and_the_tenant_come_only_from_the_signed_statement() {
    let folder = Folder::new("flow-signed");
    let open = shared(&folder, true);
    let mut sent = headers(&folder, "P.live", &["orders:read"]);
    sent.insert("traceparent", HeaderValue::from_static("00-11111111111111111111111111111111-2222222222222222-01"));
    let job = check(&open, &sent, b"{}", true).ok().unwrap().job(1, b"{}");
    assert_eq!((job.trace.as_str(), job.tenant.as_str()), ("", "acme"));
    // Any change breaks the signature.
    let header = sent[statement::HEADER].to_str().unwrap().replacen('e', "f", 1);
    sent.insert(statement::HEADER, HeaderValue::from_str(&header).unwrap());
    assert!(check(&open, &sent, b"{}", true).is_err());
    sent.remove(statement::HEADER);
    assert!(check(&open, &sent, b"{}", true).is_err());
}

#[test]
fn one_frame_waits_and_a_reader_that_leaves_cancels_the_method() {
    let folder = Folder::new("flow-leaves");
    let shared = shared(&folder, true);
    let mut response = serve_flow::serve(&shared, &headers(&folder, "P.live", &[]), b"{}").ok().unwrap();
    let running = shared.running.get().unwrap();
    let Ok(Item::Flow(job)) = running.taken.try_lock().unwrap().try_recv() else {
        panic!("no flow to run");
    };
    let frames = running.flows.sender(job.id).unwrap();
    assert!(frames.try_send(frames::item(b"1")).is_ok());
    // The reader is behind: the next item has to wait.
    assert!(frames.try_send(frames::item(b"2")).is_err());
    let mut context = Context::from_waker(Waker::noop());
    let parts = response.parts.as_mut().unwrap();
    assert!(matches!(parts.poll_next(&mut context), Poll::Ready(Some(Ok(_)))));
    assert!(frames.try_send(frames::item(b"2")).is_ok());
    // The limit of one flow is taken until the reader leaves.
    assert!(serve_flow::serve(&shared, &headers(&folder, "P.live", &[]), b"{}").is_err());
    drop(response);
    assert_eq!(running.cancelled.try_lock().unwrap().try_recv().ok(), Some(job.id));
    assert!(frames.try_send(frames::item(b"3")).is_err());
}

#[tokio::test]
async fn a_peer_that_leaves_cancels_its_call_also_when_the_job_queue_is_full() {
    let folder = Folder::new("call-leaves");
    let shared = shared(&folder, true);
    let running = shared.running.get().unwrap();
    let sent = headers(&folder, "P.price", &[]);
    let mut call = Box::pin(crate::listener::serve(&shared, &sent, b"{}"));
    let mut context = Context::from_waker(Waker::noop());
    assert!(call.as_mut().poll(&mut context).is_pending());
    while running.queue.try_send(Item::Cancel(0)).is_ok() {}
    drop(call);
    assert!(running.cancelled.try_lock().unwrap().try_recv().is_ok());
}

#[tokio::test]
async fn a_call_or_flow_that_is_refused_for_a_full_queue_cancels_nothing() {
    let folder = Folder::new("call-refused");
    let shared = shared(&folder, true);
    let running = shared.running.get().unwrap();
    while running.queue.try_send(Item::Cancel(0)).is_ok() {}
    assert!(crate::listener::serve(&shared, &headers(&folder, "P.price", &[]), b"{}").await.is_err());
    assert!(serve_flow::serve(&shared, &headers(&folder, "P.live", &[]), b"{}").is_err());
    assert!(running.cancelled.try_lock().unwrap().try_recv().is_err());
}

#[test]
fn a_flow_that_the_two_sides_describe_differently_is_refused() {
    let method = |flow: serde_json::Value| {
        serde_json::json!({"P": {"live": {"writes": false, "args": {"type": "object"}, "answer": null, "flow": flow}}})
    };
    let mine = method(serde_json::json!({"type": "integer"}));
    for theirs in [serde_json::json!(null), serde_json::json!({"type": "string"})] {
        let theirs = serde_json::json!({"access": "", "contracts": method(theirs)});
        assert!(compat::check("P", "", &mine, &theirs).is_err());
    }
    let same = serde_json::json!({"access": "", "contracts": mine});
    assert!(compat::check("P", "", &same["contracts"], &same).is_ok());
}
