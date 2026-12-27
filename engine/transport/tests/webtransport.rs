//! A session route over WebTransport, against the independent client aioquic.

mod support;

use std::fmt::Write;
use std::process::Command;
use std::sync::Arc;

use http::{Method, StatusCode};
use v2_core::Response;
use v2_runtime::{Frame, Incoming, Received, Reply, Route, SessionInput, SessionRule};
use v2_security::Origins;
use v2_transport::Limits;

/// Sends every binary message back, and closes with 4000 on `close`.
fn echo() -> Route {
    let rule = SessionRule {
        input: SessionInput::Bytes,
        origins: Arc::new(Origins::new(&["https://client.example".to_owned()])),
        protocols: Vec::new(),
    };
    Route::new(Method::GET, "/echo", |call, _| {
        let link = call.session.expect("a session route");
        let (changed, mut wait) = tokio::sync::mpsc::unbounded_channel();
        link.on_change(move || {
            let _ = changed.send(());
        });
        Reply::Later(Box::pin(async move {
            loop {
                match link.receive() {
                    Received::Message(Incoming::Bytes(bytes)) if bytes.as_ref() == b"close" => {
                        link.close(4000);
                    }
                    Received::Message(Incoming::Bytes(bytes)) => {
                        link.send(Frame::Binary(bytes));
                    }
                    Received::Wait => {
                        wait.recv().await;
                    }
                    _ => break,
                }
            }
            Response::empty(StatusCode::OK)
        }))
    })
    .session(rule)
}

#[tokio::test]
#[ignore = "set VECTOR_TEST_AIOQUIC to a Python executable with aioquic installed"]
async fn an_independent_client_talks_and_is_closed() {
    let python = std::env::var_os("VECTOR_TEST_AIOQUIC").expect("set VECTOR_TEST_AIOQUIC");
    let server = support::serve(vec![echo()], Limits::default());
    let mut cert = String::new();
    for byte in server.cert.as_ref() {
        write!(cert, "{byte:02x}").unwrap();
    }
    let port = server.running.addr().port().to_string();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(python)
            .args(["-u", "-c", include_str!("webtransport_client.py"), &port, &cert])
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
}
