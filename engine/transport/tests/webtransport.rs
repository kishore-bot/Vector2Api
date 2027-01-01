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

/// Runs one of the Python clients against a server with the echo route.
async fn client(script: &str, args: &[&str]) {
    let python = std::env::var_os("VECTOR_TEST_AIOQUIC").expect("set VECTOR_TEST_AIOQUIC");
    let server = support::serve(vec![echo()], Limits::default());
    let mut cert = String::new();
    for byte in server.cert.as_ref() {
        write!(cert, "{byte:02x}").unwrap();
    }
    let port = server.running.addr().port().to_string();
    let (script, args) = (script.to_owned(), args.iter().map(|&one| one.to_owned()).collect::<Vec<_>>());
    let output = tokio::task::spawn_blocking(move || {
        Command::new(python)
            .args(["-u", "-c", &script, &port, &cert])
            .args(args)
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

#[tokio::test]
#[ignore = "set VECTOR_TEST_AIOQUIC to a Python executable with aioquic installed"]
async fn a_hostile_client_is_cut_and_gives_its_seat_back() {
    client(include_str!("webtransport_attacks.py"), &["48", "60"]).await;
}

#[tokio::test]
#[ignore = "set VECTOR_TEST_AIOQUIC to a Python executable with aioquic installed"]
async fn an_independent_client_talks_and_is_closed() {
    client(include_str!("webtransport_client.py"), &[]).await;
}
