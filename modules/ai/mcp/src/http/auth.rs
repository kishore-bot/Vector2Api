//! The words of a refused caller and the protected resource metadata (RFC 9728).
//! All of it is made once, at open.

use v2_jsonrpc::text;

use crate::settings::{Config, web_url};

pub(crate) struct Auth {
    /// `www-authenticate` of a 401.
    pub unknown: String,
    /// `www-authenticate` of a 403, when an access permission is set.
    pub forbidden: String,
    /// The metadata document, when an authorization server is set.
    pub metadata: Option<Vec<u8>>,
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
        Self { unknown, forbidden, metadata: resource.map(|resource| metadata(config, resource)) }
    }
}

fn metadata(config: &Config, resource: &str) -> Vec<u8> {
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
    if let Some(permission) = &config.permission {
        out.extend_from_slice(b",\"scopes_supported\":[");
        text(&mut out, permission);
        out.push(b']');
    }
    out.push(b'}');
    out
}
