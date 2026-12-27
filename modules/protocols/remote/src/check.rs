//! What both paths of the listener check: the certificate, the signed statement
//! and what the peer may ask.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::StatusCode;
use rustls::pki_types::CertificateDer;
use v2_core::Response;
use v2_transport::PEER_CERTIFICATE;

use crate::identity;
use crate::listener::{Shared, failure};
use crate::state::{Job, Once, Running};
use crate::statement;

/// A call that passed every check of the listener.
pub(crate) struct Checked<'a> {
    pub running: &'a Running,
    pub peer: String,
    pub found: statement::Statement,
    contract: String,
    method: String,
    pub writes: bool,
}

impl Checked<'_> {
    pub fn job(self, id: u64, body: &[u8]) -> Job {
        Job {
            id,
            contract: self.contract,
            method: self.method,
            tag: self.found.tag,
            tenant: self.found.tenant,
            user: self.found.user,
            permissions: self.found.permissions,
            left_ms: self.found.left_ms,
            depth: self.found.depth,
            writes: self.writes,
            body: body.to_vec(),
            trace: self.found.trace,
            idle_ms: 0,
        }
    }
}

/// The certificate, the statement and what the peer may ask. `flow`: the path of
/// flows, which takes only methods that answer one, and the other path none.
pub(crate) fn check<'a>(
    shared: &'a Shared,
    headers: &http::HeaderMap,
    body: &[u8],
    flow: bool,
) -> Result<Checked<'a>, Response> {
    let unavailable = |why: &str| failure(StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE", why, true);
    let forbidden = |why: &str| failure(StatusCode::FORBIDDEN, "E_FORBIDDEN", why, true);
    let running = shared.running.get().ok_or_else(|| unavailable("not started"))?;
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    // Written by the server from the handshake, over anything the peer wrote.
    let certificate = text(PEER_CERTIFICATE).and_then(|value| STANDARD.decode(value).ok());
    let certificate = CertificateDer::from(certificate.ok_or_else(|| forbidden("no certificate"))?);
    let mut named = running.peers.keys().filter(|name| identity::names(&certificate, name));
    let (Some(peer), None) = (named.next(), named.next()) else {
        return Err(forbidden("the certificate is not of one service of this app"));
    };
    let header = text(statement::HEADER).ok_or_else(|| forbidden("no statement"))?;
    let me = &running.identity.name;
    let found = statement::open(header, &certificate, peer, me, body).map_err(forbidden)?;
    // The rules are looked up by permission name, so both must have the same.
    if found.access != statement::hash(running.access.as_bytes()) {
        return Err(unavailable("Access(roles=..., rules=...) is not the same in both services"));
    }
    let (contract, method) = found.method.split_once('.').ok_or_else(|| forbidden("no method"))?;
    if !running.allowed.contains(&(peer.clone(), contract.to_owned())) {
        return Err(forbidden(&format!(
            "no feature of {peer} names the feature of {contract} in needs=, so it may not call it"
        )));
    }
    let Some(described) = running.contracts.get(contract).and_then(|one| one.get(method)) else {
        return Err(forbidden(&format!("{me} has no {contract}.{method}")));
    };
    if described.get("flow").is_some_and(|item| !item.is_null()) != flow {
        return Err(forbidden(&format!("{me} gives {contract}.{method} on another path")));
    }
    let writes = described.get("writes").and_then(serde_json::Value::as_bool).unwrap_or(true);
    // A read may be repeated; a command runs for one statement once.
    if writes {
        match running.use_once(&found.nonce, found.ends, statement::now_ms()) {
            Once::First => {}
            Once::Again => return Err(forbidden("this statement was used already")),
            Once::Full => return Err(unavailable("too many commands in the last seconds")),
        }
    }
    let (contract, method) = (contract.to_owned(), method.to_owned());
    let peer = peer.clone();
    Ok(Checked { running, peer, found, contract, method, writes })
}
