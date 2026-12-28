//! Asks the OSV batch API (`/v1/querybatch`) over TLS. Only names and versions
//! leave this computer. Every answer is checked: anything that is not the whole,
//! expected answer is an error, never "no fault".

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::one_id;
use super::packages::Package;

const BATCH: usize = 500;
const PAGES: usize = 20;
const ANSWER_LIMIT: usize = 4 * 1024 * 1024;
const ONE_REQUEST: Duration = Duration::from_secs(20);
const EVERYTHING: Duration = Duration::from_secs(120);

/// The faults of each package that was asked about.
pub(crate) type Faults = BTreeMap<Package, BTreeSet<String>>;

pub(crate) struct Server {
    pub host: String,
    pub port: u16,
    pub tls: Arc<ClientConfig>,
    pub time: Duration,
}

impl Server {
    /// api.osv.dev, trusted as this computer trusts.
    pub fn public() -> Result<Self, String> {
        let roots = rustls_native_certs::load_native_certs().certs;
        Ok(Self {
            host: "api.osv.dev".into(),
            port: 443,
            tls: trust(roots)?,
            time: ONE_REQUEST,
        })
    }
}

pub(crate) fn trust(roots: Vec<CertificateDer<'static>>) -> Result<Arc<ClientConfig>, String> {
    let mut store = rustls::RootCertStore::empty();
    store.add_parsable_certificates(roots);
    if store.is_empty() {
        return Err("this computer has no trusted root certificates".into());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_root_certificates(store)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Asks about every package and follows the pages of each answer.
pub(crate) fn ask(server: &Server, packages: &BTreeSet<Package>) -> Result<Faults, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let found = runtime.block_on(async {
        match tokio::time::timeout(EVERYTHING, all(server, packages)).await {
            Ok(found) => found,
            Err(_) => Err("the whole check took too long".into()),
        }
    });
    // A name lookup that hangs must not hold the command.
    runtime.shutdown_background();
    found
}

async fn all(server: &Server, packages: &BTreeSet<Package>) -> Result<Faults, String> {
    let mut found: Faults = packages.iter().map(|one| (one.clone(), BTreeSet::new())).collect();
    let list: Vec<&Package> = packages.iter().collect();
    for batch in list.chunks(BATCH) {
        let mut pending: Vec<(&Package, Option<String>)> = batch.iter().map(|one| (*one, None)).collect();
        let mut pages = 0;
        while !pending.is_empty() {
            pages += 1;
            if pages > PAGES {
                return Err("the server has more pages than the limit".into());
            }
            let body = queries(&pending);
            let answer = timed(server, "/v1/querybatch", body).await?;
            let results = read(&answer, pending.len())?;
            let mut more = Vec::new();
            for ((package, _), (ids, token)) in pending.into_iter().zip(results) {
                found.entry(package.clone()).or_default().extend(ids);
                if token.is_some() {
                    more.push((package, token));
                }
            }
            pending = more;
        }
    }
    // Only a package with two ids can hold one fault twice.
    for (package, ids) in found.iter_mut().filter(|(_, ids)| ids.len() > 1) {
        let answer = timed(server, "/v1/query", one_id::question(package)).await?;
        one_id::merge(ids, &answer)?;
    }
    Ok(found)
}

async fn timed(server: &Server, path: &str, body: Vec<u8>) -> Result<Vec<u8>, String> {
    match tokio::time::timeout(server.time, post(server, path, body)).await {
        Ok(answer) => answer,
        Err(_) => Err(format!("{} did not answer in time", server.host)),
    }
}

fn queries(pending: &[(&Package, Option<String>)]) -> Vec<u8> {
    let queries: Vec<Value> = pending
        .iter()
        .map(|((name, version), token)| {
            let mut query = json!({"package": {"ecosystem": "PyPI", "name": name}, "version": version});
            if let Some(token) = token {
                query["page_token"] = json!(token);
            }
            query
        })
        .collect();
    json!({ "queries": queries }).to_string().into_bytes()
}

async fn post(server: &Server, path: &str, body: Vec<u8>) -> Result<Vec<u8>, String> {
    let host = &server.host;
    let failed = |what: &str, error: &dyn std::fmt::Display| format!("{what} {host}: {error}");
    let tcp = TcpStream::connect((host.as_str(), server.port))
        .await
        .map_err(|error| failed("cannot reach", &error))?;
    let name = ServerName::try_from(host.clone()).map_err(|error| failed("bad name", &error))?;
    let stream = TlsConnector::from(Arc::clone(&server.tls))
        .connect(name, tcp)
        .await
        .map_err(|error| failed("no safe connection to", &error))?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| failed("cannot talk to", &error))?;
    let driver = tokio::spawn(connection);
    let request = hyper::Request::post(path)
        .header(HOST, host.as_str())
        .header(USER_AGENT, "vector2-audit")
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .map_err(|error| error.to_string())?;
    let answer = sender
        .send_request(request)
        .await
        .map_err(|error| failed("no answer from", &error))?;
    // A redirect is not followed: the names go to this host only.
    if answer.status() != 200 {
        return Err(format!("{host} answered {}", answer.status()));
    }
    let body = Limited::new(answer.into_body(), ANSWER_LIMIT)
        .collect()
        .await
        .map_err(|error| failed("the answer is cut off or too large from", &error))?
        .to_bytes();
    driver.abort();
    Ok(body.to_vec())
}

/// The ids and the next page token of each query, in their order.
type Page = (Vec<String>, Option<String>);

fn read(answer: &[u8], asked: usize) -> Result<Vec<Page>, String> {
    let wrong = || "the answer of the server is not what OSV says it sends".to_owned();
    let answer: Value = serde_json::from_slice(answer).map_err(|_| wrong())?;
    let results = answer.get("results").and_then(Value::as_array).ok_or_else(wrong)?;
    if results.len() != asked {
        return Err(wrong());
    }
    results
        .iter()
        .map(|result| {
            let result = result.as_object().filter(|one| !one.contains_key("error")).ok_or_else(wrong)?;
            let mut ids = Vec::new();
            if let Some(vulns) = result.get("vulns") {
                for vuln in vulns.as_array().ok_or_else(wrong)? {
                    let id = vuln.get("id").and_then(Value::as_str).filter(|id| plain_id(id));
                    ids.push(id.ok_or_else(wrong)?.to_owned());
                }
            }
            let token = match result.get("next_page_token") {
                None => None,
                Some(Value::String(token)) if token.is_empty() => None,
                Some(Value::String(token)) if token.len() <= 4096 => Some(token.clone()),
                Some(_) => return Err(wrong()),
            };
            Ok((ids, token))
        })
        .collect()
}

/// An id is printed on a terminal, so nothing but these letters.
pub(super) fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}
