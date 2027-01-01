//! The words of a refused caller and the protected resource metadata (RFC 9728).
//! All of it is made once, at open.

use v2_jsonrpc::text;

use crate::settings::{Config, web_url};

pub(crate) struct Auth {
    /// `www-authenticate` of a 401.
    pub unknown: String,
    /// `www-authenticate` of a 403, when an access permission is set.
    pub forbidden: String,
    /// An authorization server is set, so there is a metadata document.
    pub metadata: bool,
}

impl Auth {
    pub(crate) fn new(config: &Config) -> Self {
        let mut hints = Vec::new();
        let resource = config.resource.as_deref().filter(|_| !config.servers.is_empty());
        if let Some((origin, path)) = resource.and_then(web_url) {
            hints.push(format!("resource_metadata=\"{origin}/.well-known/oauth-protected-resource{path}\""));
        }
        if let Some(permission) = &config.permission {
            hints.push(format!("scope=\"{permission}\""));
        }
        let unknown = match hints.is_empty() {
            true => "Bearer".to_owned(),
            false => format!("Bearer {}", hints.join(", ")),
        };
        hints.insert(0, "error=\"insufficient_scope\"".to_owned());
        let forbidden = format!("Bearer {}", hints.join(", "));
        Self { unknown, forbidden, metadata: resource.is_some() }
    }
}

/// The description of the endpoint (RFC 9728). `tools`: the permissions of the tools. A
/// client asks its login server for exactly these scopes, and not for everything there.
pub(crate) fn metadata(config: &Config, tools: &[&str]) -> Vec<u8> {
    let resource = config.resource.as_deref().unwrap_or_default();
    let mut out = b"{\"resource\":".to_vec();
    text(&mut out, resource);
    out.extend_from_slice(b",\"authorization_servers\":[");
    for (at, server) in config.servers.iter().enumerate() {
        if at > 0 {
            out.push(b',');
        }
        text(&mut out, server);
    }
    out.extend_from_slice(b"],\"bearer_methods_supported\":[\"header\"]");
    let mut scopes: Vec<&str> = config.permission.as_deref().into_iter().chain(tools.iter().copied()).collect();
    scopes.sort_unstable();
    scopes.dedup();
    if !scopes.is_empty() {
        out.extend_from_slice(b",\"scopes_supported\":[");
        for (at, scope) in scopes.iter().enumerate() {
            if at > 0 {
                out.push(b',');
            }
            text(&mut out, scope);
        }
        out.push(b']');
    }
    out.push(b'}');
    out
}
