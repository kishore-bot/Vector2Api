//! The rules for the values of `[mcp]`.

use std::collections::HashSet;
use std::net::IpAddr;

use super::{Config, MAX_ORIGINS, MAX_SERVERS, MAX_TOOLS, PATH};

pub(super) fn all(config: &mut Config) -> Result<(), String> {
    tools(&config.tools, &config.writes)?;
    origins(&mut config.origins)?;
    if let Some(permission) = &config.permission
        && !scope(permission)
    {
        return Err("[mcp] permission must be one scope word of 1 to 100 visible characters".into());
    }
    if let Some(resource) = &config.resource
        && web_url(resource).is_none_or(|(_, path)| path != PATH)
    {
        return Err(format!(
            "[mcp] resource must be the public URL of the endpoint, such as https://api.example.com{PATH}"
        ));
    }
    if config.servers.len() > MAX_SERVERS || config.servers.iter().any(|server| web_url(server).is_none()) {
        return Err(format!(
            "[mcp] authorization_servers takes up to {MAX_SERVERS} HTTPS URLs (http only for localhost)"
        ));
    }
    if !config.servers.is_empty() && config.resource.is_none() {
        return Err(format!(
            "[mcp] authorization_servers needs resource, the public URL of the endpoint, such as \
             https://api.example.com{PATH}"
        ));
    }
    Ok(())
}

fn tools(tools: &[String], writes: &[String]) -> Result<(), String> {
    if tools.is_empty() && writes.is_empty() {
        return Err("[mcp] needs the routes that are tools, such as tools = [\"Orders.get\"]".into());
    }
    if tools.len() + writes.len() > MAX_TOOLS {
        return Err(format!("[mcp] takes at most {MAX_TOOLS} tools. Offer fewer routes."));
    }
    let mut seen = HashSet::new();
    for name in tools.iter().chain(writes) {
        let valid = (1..=128).contains(&name.len())
            && name.contains('.')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !valid {
            return Err(format!(
                "[mcp] {name:?} is not a tool name. Write Unit.method with ASCII letters, digits, _ or -."
            ));
        }
        if !seen.insert(name) {
            return Err(format!(
                "[mcp] {name} is named twice. Keep it once: in tools when it reads, in writes when it changes."
            ));
        }
    }
    Ok(())
}

fn origins(origins: &mut [String]) -> Result<(), String> {
    if origins.len() > MAX_ORIGINS {
        return Err(format!("[mcp] origins takes at most {MAX_ORIGINS} origins"));
    }
    for origin in origins {
        if web_url(origin).is_none_or(|(_, path)| !path.is_empty()) {
            return Err(format!(
                "[mcp] origin {origin:?} must be like https://app.example.com, without a path or a last /"
            ));
        }
        origin.make_ascii_lowercase();
    }
    Ok(())
}

/// The characters of a scope token (RFC 6750).
fn scope(value: &str) -> bool {
    (1..=100).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

/// `(scheme://authority, path)` of an HTTPS URL, or of an HTTP one to loopback,
/// without query or fragment. It is safe inside a quoted header value.
pub(crate) fn web_url(value: &str) -> Option<(&str, &str)> {
    if !value.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\' | b'?' | b'#' | b'@')) {
        return None;
    }
    let (scheme, rest) = value.split_once("://")?;
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = match authority.strip_prefix('[') {
        // Only a port may follow the bracket.
        Some(v6) => match v6.split_once(']')? {
            (host, after) if after.is_empty() || after.starts_with(':') => host,
            _ => return None,
        },
        None => authority.split(':').next()?,
    };
    let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if host.is_empty() || !(scheme == "https" || scheme == "http" && loopback) {
        return None;
    }
    let origin_end = scheme.len() + "://".len() + authority_end;
    Some(value.split_at(origin_end))
}

#[cfg(test)]
mod tests {
    use super::web_url;

    #[test]
    fn only_a_port_may_follow_the_bracket_of_an_ipv6_address() {
        assert!(web_url("http://[::1]:9/x").is_some());
        assert!(web_url("http://[::1]evil.com/x").is_none());
        assert!(web_url("https://[::1]evil.com/x").is_none());
    }
}
