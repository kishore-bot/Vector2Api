//! WebTransport interoperability against the optional aioquic test client.

use std::fmt::Write;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use http::{Method, StatusCode};
use v2_core::Response;
use v2_kit::{certificate, until};
use v2_runtime::{App, Reply, Route};
use v2_security::{Caller, StaticTokens};
use v2_transport::{Limits, Tls};
use v2_webtransport::WebTransport;

struct Cancelled(Arc<AtomicUsize>);

impl Drop for Cancelled {
    fn drop(&mut self) {
        self.0.fetch_add(1, SeqCst);
    }
}

#[tokio::test]
#[ignore = "set VECTOR_TEST_AIOQUIC to a Python executable with aioquic installed"]
async fn independent_client_round_trip_and_disconnect() {
    let python = std::env::var_os("VECTOR_TEST_AIOQUIC").expect("set VECTOR_TEST_AIOQUIC");
    let (der, key) = certificate();
    let mut cert = String::new();
    for byte in der.as_ref() {
        write!(cert, "{byte:02x}").unwrap();
    }
    let started = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));
    let tokens = Arc::new(StaticTokens::new(&[(
        "fixture",
        Caller { id: 1, tenant: 1 },
    )]));
    let wait = Route::new(Method::GET, "/wait", {
        let started = started.clone();
        let cancelled = cancelled.clone();
        move |_, _| {
            let started = started.clone();
            let cancelled = cancelled.clone();
            Reply::Later(Box::pin(async move {
                let _cancelled = Cancelled(cancelled);
                started.fetch_add(1, SeqCst);
                std::future::pending().await
            }))
        }
    })
    .bearer(tokens.clone());
    let app = App::new(vec![
        wait,
        Route::new(Method::GET, "/status", {
            let started = started.clone();
            move |_, _| {
                Reply::Now(Response::json(
                    started.load(SeqCst).to_string().into_bytes(),
                ))
            }
        })
        .bearer(tokens.clone()),
        Route::new(Method::POST, "/echo", |_, body| {
            Reply::Now(Response::empty(StatusCode::OK).body(body))
        })
        .bearer(tokens.clone()),
        // A QUERY session is a read, so it also answers datagrams.
        Route::new(Method::QUERY, "/query", |_, body| {
            Reply::Now(Response::empty(StatusCode::OK).body(body))
        })
        .bearer(tokens),
    ])
    .unwrap();
    let server = WebTransport::serve(
        "127.0.0.1:0".parse().unwrap(),
        Tls::new(vec![der], key),
        Limits::default(),
        Arc::new(app),
        Arc::default(),
        vec!["https://client.example".to_owned()],
    )
    .unwrap();
    let port = server.addr().port().to_string();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(python)
            .args([
                "-u",
                "-c",
                include_str!("webtransport_client.py"),
                &port,
                &cert,
            ])
            .output()
            .expect("start aioquic client")
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{}", String::from_utf8_lossy(&output.stdout).trim_end());
    until(|| cancelled.load(SeqCst) == 1).await;
}
