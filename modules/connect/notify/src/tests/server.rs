//! A provider on this computer: it keeps each request and answers from a list.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

/// (path, authorization, body) of each request.
pub(crate) type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

pub(crate) struct Server {
    pub(crate) url: String,
    pub(crate) seen: Seen,
}

/// An answer of status 0 closes the connection once the request is read.
type Answers = Arc<Mutex<VecDeque<(u16, String)>>>;

async fn serve(mut socket: impl AsyncRead + AsyncWrite + Unpin, seen: Seen, answers: Answers) {
    let mut got = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&got).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let header = |name: &str| {
                let found = head.lines().filter_map(|line| line.split_once(':'));
                let mut found = found.filter(|(have, _)| have.eq_ignore_ascii_case(name));
                found.next().map_or(String::new(), |(_, value)| value.trim().to_owned())
            };
            if body.len() >= header("content-length").parse::<usize>().unwrap_or(0) {
                let path = head.split(' ').nth(1).unwrap_or("").to_owned();
                seen.lock().unwrap().push((path, header("authorization"), body.to_owned()));
                let (status, answer) = answers.lock().unwrap().pop_front().unwrap_or((599, String::new()));
                if status != 0 {
                    let out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
                return;
            }
        }
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => got.extend_from_slice(&buffer[..read]),
        }
    }
}

async fn start_with(answers: &[(u16, &str)], tls: Option<TlsAcceptor>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let url = format!("{scheme}://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let answers: Answers = Arc::new(Mutex::new(answers.iter().map(|(s, b)| (*s, (*b).to_owned())).collect()));
    let kept = seen.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            match &tls {
                Some(tls) => {
                    if let Ok(socket) = tls.accept(socket).await {
                        tokio::spawn(serve(socket, kept.clone(), answers.clone()));
                    }
                }
                None => {
                    tokio::spawn(serve(socket, kept.clone(), answers.clone()));
                }
            }
        }
    });
    Server { url, seen }
}

pub(crate) async fn start(answers: &[(u16, &str)]) -> Server {
    start_with(answers, None).await
}

/// HTTPS with a certificate that no one has signed.
pub(crate) async fn start_untrusted() -> Server {
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    start_with(&[(201, "{}")], Some(TlsAcceptor::from(Arc::new(config)))).await
}
