//! A slow client: a new HTTP/1.1 connection that sends its body over 10 seconds.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::app::Kind;
use crate::client::{Answer, Shared, judge};
use crate::stats::Outcome;
use crate::wire::{Result, Target};
use crate::writes;

const PIECES: usize = 10;

fn connector(target: &Target) -> Result<TlsConnector> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(target.cert.clone())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsConnector::from(Arc::new(tls)))
}

async fn trickle(target: &Target, path: &str, token: &str, body: &Bytes) -> Result<Answer> {
    let stream = TcpStream::connect(target.addr).await?;
    let mut tls = connector(target)?.connect(ServerName::try_from("localhost")?, stream).await?;
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer {token}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    tls.write_all(head.as_bytes()).await?;
    for piece in body.chunks(body.len().div_ceil(PIECES)) {
        tls.write_all(piece).await?;
        tls.flush().await?;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let mut all = Vec::new();
    // The server may end without a TLS goodbye: what arrived is judged by its length.
    let ended = tls.read_to_end(&mut all).await;
    let text = all.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| format!("no answer: {ended:?}"))?;
    let head = String::from_utf8_lossy(&all[..text]).to_ascii_lowercase();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or("no status")?;
    let length: Option<usize> = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok());
    let body = Bytes::copy_from_slice(&all[text + 4..]);
    if length.is_some_and(|length| length != body.len()) {
        return Err(format!("the answer was cut: {} bytes", body.len()).into());
    }
    Ok(Answer { status, retry_after: head.contains("\r\nretry-after:"), body })
}

pub async fn run(shared: Arc<Shared>, tenant: usize) {
    let tools = shared.app.of(Kind::Tool);
    let name = &shared.app.features[tools[tenant % tools.len()]].name;
    let (body, total) = writes::sheet(tenant);
    let path = format!("/{name}/sheet");
    let token = &shared.tokens[tenant].0;
    let done = tokio::time::timeout(Duration::from_secs(45), trickle(&shared.target, &path, token, &body)).await;
    let sent = match done {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("no answer in 45 s".into()),
    };
    let (outcome, status, detail) = judge(&sent, 200, |body| writes::priced(tenant, total, body));
    shared.stats.count(tenant == 0, outcome, None);
    if outcome != Outcome::Ok {
        shared.stats.example(outcome, "slow client", status, &detail);
    }
}
