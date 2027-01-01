//! `[a2a.NAME]` with `kind = "a2a"`: one remote agent at a fixed address. Every
//! refusal says what to change and never shows a value.

use std::path::PathBuf;
use std::time::Duration;

use v2_sdk::{Error, Val, settings};

const KEYS: [&str; 8] = ["url", "token", "tenant", "permission", "private", "timeout", "max_answer", "ca"];
pub(crate) const MOST_REMOTES: usize = 16;

pub(crate) struct Server {
    pub(crate) name: String,
    /// The base address: the card is below it.
    pub(crate) url: String,
    pub(crate) token: Option<String>,
    /// Only callers of this tenant. Needed with a token, which is one account.
    pub(crate) tenant: Option<String>,
    pub(crate) permission: String,
    /// The agent may be at a private address.
    pub(crate) private: bool,
    pub(crate) timeout: Duration,
    /// The most bytes of the card and of one answer.
    pub(crate) max_answer: usize,
    pub(crate) ca: Option<PathBuf>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.debug_struct("Server").field("name", &self.name).finish_non_exhaustive()
    }
}

fn refuse(place: &str, message: &str) -> Error {
    Error::refused("bad_settings", format!("[{place}] {message}"))
}

pub(crate) fn server(name: &str, pairs: Vec<(String, Val)>) -> Result<Server, Error> {
    let place = format!("a2a.{name}");
    let place = place.as_str();
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    if name.is_empty() || name.len() > 32 || !name.bytes().all(plain) {
        return Err(refuse(place, "needs a name of at most 32 letters, digits, _ or -"));
    }
    let mut server = Server {
        name: name.to_owned(),
        url: String::new(),
        token: None,
        tenant: None,
        permission: String::new(),
        private: false,
        timeout: Duration::from_secs(10),
        max_answer: 64 * 1024,
        ca: None,
    };
    for (key, value) in pairs {
        let text = |value| settings::text(place, &key, value);
        match key.as_str() {
            "kind" => {}
            "url" => server.url = text(value)?.trim_end_matches('/').to_owned(),
            "token" => server.token = Some(text(value)?),
            "tenant" => server.tenant = Some(text(value)?),
            "permission" => server.permission = text(value)?,
            "private" => server.private = settings::bool(place, "private", &value)?,
            "timeout" => server.timeout = Duration::from_secs(settings::int(place, &key, &value, 1..=30)? as u64),
            "max_answer" => server.max_answer = settings::int(place, &key, &value, 1024..=262_144)? as usize,
            "ca" => server.ca = Some(text(value)?.into()),
            other => return Err(settings::unknown(place, other, &KEYS)),
        }
    }
    check(place, &server)?;
    Ok(server)
}

/// Whether a plain HTTP address names this computer: the client sends to no other.
fn this_computer(url: &str) -> bool {
    let authority = url.strip_prefix("http://").and_then(|rest| rest.split('/').next()).unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        // Only a port may follow the bracket: `[::1]evil.com` is not this computer.
        Some(inside) => match inside.split_once(']') {
            Some((host, after)) if after.is_empty() || after.starts_with(':') => host,
            _ => "",
        },
        None => authority.split(':').next().unwrap_or_default(),
    };
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn check(place: &str, server: &Server) -> Result<(), Error> {
    let https = server.url.starts_with("https://");
    let local = server.private && server.url.starts_with("http://");
    if local && !this_computer(&server.url) {
        return Err(refuse(place, "url may be http:// only to this computer, such as http://127.0.0.1; else use https://"));
    }
    if !(https || local) || server.url.contains(['?', '#', '@', ' ']) {
        return Err(refuse(place, "url must be https://... without a query or a user"));
    }
    if server.permission.is_empty() {
        return Err(refuse(place, "needs permission = \"...\": who may ask this agent"));
    }
    if let Some(token) = &server.token {
        if server.tenant.is_none() {
            return Err(refuse(place, "has a token, so it needs tenant = \"...\": the token is one account"));
        }
        if token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(refuse(place, "the secret token has characters that a header cannot carry"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod plain_http {
    use super::this_computer;

    #[test]
    fn only_an_address_of_this_computer_may_be_plain_http() {
        for good in ["http://localhost:8080/x", "http://127.0.0.1", "http://[::1]:9/", "http://LOCALHOST"] {
            assert!(this_computer(good), "{good}");
        }
        for bad in ["http://10.0.0.5/", "http://tools.internal", "http://[fd00::1]:9", "http://localhost.example.com", "http://[::1]evil.com"] {
            assert!(!this_computer(bad), "{bad}");
        }
    }
}
