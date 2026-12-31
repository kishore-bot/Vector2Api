//! A QUIC client that opens streams without end runs no more than the limit of
//! its connection, and what it cancels is free again.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use h3::error::Code;
use http::Method;
use support::{Client, request, serve, soon, until};
use tokio::time::timeout;
use v2_core::Response;
use v2_runtime::{Reply, Route};
use v2_transport::Limits;

#[tokio::test]
async fn a_flood_of_streams_runs_no_more_than_the_limit() {
    let alive = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(AtomicUsize::new(0));
    struct Gone(Arc<AtomicUsize>);
    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.fetch_sub(1, SeqCst);
        }
    }
    let wait = {
        let (alive, most, started) = (alive.clone(), most.clone(), started.clone());
        Route::new(Method::GET, "/wait", move |_, _| {
            started.fetch_add(1, SeqCst);
            most.fetch_max(alive.fetch_add(1, SeqCst) + 1, SeqCst);
            let gone = Gone(alive.clone());
            Reply::Later(Box::pin(async move {
                let _gone = gone;
                std::future::pending::<Response>().await
            }))
        })
    };
    let server = serve(
        vec![wait],
        Limits {
            max_streams_per_connection: 4,
            ..Limits::default()
        },
    );
    let client = Client::connect(&server).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        let mut stream = soon(client.open(request("GET", "/wait").body(()).unwrap())).await.unwrap();
        stream.finish().await.unwrap();
        held.push(stream);
    }
    until(|| started.load(SeqCst) == 4).await;
    // The fifth stream does not even open.
    let fifth = client.open(request("GET", "/wait").body(()).unwrap());
    assert!(timeout(Duration::from_millis(300), fifth).await.is_err());
    // Cancelled streams stop their handlers and make room, again and again.
    for round in 1..=5 {
        for mut stream in held.drain(..) {
            stream.stop_stream(Code::H3_REQUEST_CANCELLED);
            stream.stop_sending(Code::H3_REQUEST_CANCELLED);
        }
        until(|| alive.load(SeqCst) == 0).await;
        for _ in 0..4 {
            let mut stream = soon(client.open(request("GET", "/wait").body(()).unwrap())).await.unwrap();
            stream.finish().await.unwrap();
            held.push(stream);
        }
        until(|| started.load(SeqCst) == 4 * (round + 1)).await;
    }
    assert!(most.load(SeqCst) <= 4);
}
