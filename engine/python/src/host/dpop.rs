//! DPoP (RFC 9449) of the app: whether it is in use, where clients send their
//! requests, the key of the nonce and the store of used proofs.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_config::{Config, SecuritySettings, ServerSettings};
use v2_dpop::{LocalReplay, NonceKey, Replay, normal_origin, normal_url};
use v2_runtime::Dpop;

use crate::errors::{from_core, stop};

/// The shortest secret for nonces.
const MIN_KEY: usize = 32;

/// What `vector.toml` and the vault say, read once.
pub(super) struct Asked {
    origins: Vec<String>,
    nonce: bool,
    secret: Option<String>,
}

/// `None` when no module takes bound tokens: then nothing changes.
pub(super) fn asked(config: &mut Config, security: &SecuritySettings) -> PyResult<Option<Asked>> {
    if !config.dpop_in_use() {
        return Ok(None);
    }
    let mut origins = Vec::new();
    for written in &security.dpop_origins {
        let Some(origin) = normal_origin(written) else {
            stop!("vector.toml [security]: dpop_origins takes addresses such as \"https://api.example.com\", without a path");
        };
        origins.push(origin);
    }
    // The public address of the login is one of the app, when it stands alone.
    if origins.is_empty()
        && let Some(issuer) = config.login_issuer().and_then(|issuer| normal_url(&issuer))
        && let Some(origin) = origin_of(&issuer)
    {
        origins.push(origin);
    }
    if origins.is_empty() && config.flavor != "dev" {
        stop!(
            "dpop needs to know the address that clients use: a proof names it, and the Host header of a \
             request cannot be trusted. Set dpop_origins = [\"https://api.example.com\"] in [security]."
        );
    }
    let secret = config.secret("security", "dpop_nonce_key").map_err(from_core)?;
    if secret.as_ref().is_some_and(|secret| secret.len() < MIN_KEY) {
        stop!("the secret security.dpop_nonce_key needs at least 32 characters. Make one with `openssl rand -base64 32`");
    }
    Ok(Some(Asked { origins, nonce: security.dpop_nonce, secret }))
}

/// `scheme://host[:port]` of an address in normal form.
fn origin_of(url: &str) -> Option<String> {
    let start = url.find("://")? + 3;
    let end = url[start..].find('/').map_or(url.len(), |at| start + at);
    normal_origin(&url[..end])
}

/// In dev without an address: this computer, on the port of the app.
fn loopback(server: &ServerSettings) -> Vec<String> {
    let port = server.port;
    let mut schemes = vec!["https"];
    if server.http_tcp {
        schemes.push("http");
    }
    let hosts = ["localhost", "127.0.0.1", "[::1]"];
    let all = schemes.iter().flat_map(|scheme| hosts.iter().map(move |host| format!("{scheme}://{host}:{port}")));
    all.filter_map(|one| normal_origin(&one)).collect()
}

/// The check of one worker. `shared`: the store and the nonce key of all workers.
pub(super) fn build(
    asked: &Asked,
    server: &ServerSettings,
    shared: Option<(Replay, [u8; 32])>,
) -> PyResult<Arc<Dpop>> {
    let (replay, random) = match shared {
        Some((replay, key)) => (replay, key),
        None => {
            let Some(key) = NonceKey::random() else { stop!("the system gives no random numbers") };
            (Arc::new(LocalReplay::default()) as Replay, key)
        }
    };
    let origins = match asked.origins.is_empty() {
        true => loopback(server),
        false => asked.origins.clone(),
    };
    let key = asked.secret.as_ref().map_or(&random[..], |secret| secret.as_bytes());
    let nonce = asked.nonce.then(|| NonceKey::from_secret(key));
    Ok(Arc::new(Dpop::new(origins, nonce, replay)))
}
