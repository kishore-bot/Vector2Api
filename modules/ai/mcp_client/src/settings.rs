//! `[mcp_client.NAME]` of vector.toml, checked. Every refusal says what to change
//! and never shows a value.

use std::path::PathBuf;
use std::time::Duration;

use v2_sdk::{Args, Error, Settings, Val, settings};

const KEYS: [&str; 12] = [
    "kind", "url", "token", "tenant", "permission", "tools", "writes", "agreed", "private", "timeout", "max_answer",
    "ca",
];
const MOST_SERVERS: usize = 16;
const MOST_TOOLS: usize = 32;

/// One server and what of it may be used.
pub(crate) struct Server {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) token: Option<String>,
    /// Only callers of this tenant. Needed with a token, which is one account.
    pub(crate) tenant: Option<String>,
    pub(crate) permission: String,
    pub(crate) reads: Vec<String>,
    pub(crate) writes: Vec<String>,
    /// Tool name and the digest that a person agreed to.
    pub(crate) agreed: Vec<(String, String)>,
    /// The server may be at a private address.
    pub(crate) private: bool,
    pub(crate) timeout: Duration,
    /// The most bytes of one answer.
    pub(crate) max_answer: usize,
    pub(crate) ca: Option<PathBuf>,
}

impl Server {
    pub(crate) fn lists(&self, tool: &str) -> bool {
        self.reads.iter().chain(&self.writes).any(|one| one == tool)
    }

    pub(crate) fn agreed(&self, tool: &str) -> Option<&str> {
        self.agreed.iter().find(|(name, _)| name == tool).map(|(_, digest)| digest.as_str())
    }
}

#[derive(Default)]
pub struct Config {
    pub(crate) servers: Vec<Server>,
}

fn refuse(place: &str, message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{place}] {message}"))
}

/// A name that a header and a model can carry.
pub(crate) fn tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn names(place: &str, key: &str, value: Val) -> Result<Vec<String>, Error> {
    let names = settings::texts(place, key, value)?;
    if names.iter().any(|name| !tool_name(name)) {
        return Err(refuse(place, format_args!("{key} holds a name with other characters than letters, digits, _ - .")));
    }
    Ok(names)
}

/// `"search 3f2a..."`: the tool and its digest.
fn agreements(place: &str, value: Val) -> Result<Vec<(String, String)>, Error> {
    let wrong = || refuse(place, "agreed is a list such as [\"search 3f2a...\"], as `vector2 mcp-tools` prints it");
    settings::texts(place, "agreed", value)?
        .iter()
        .map(|line| {
            let (name, digest) = line.split_once(' ').ok_or_else(wrong)?;
            let hex = digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !hex || !tool_name(name) {
                return Err(wrong());
            }
            Ok((name.to_owned(), digest.to_owned()))
        })
        .collect()
}

pub(crate) fn server(name: &str, pairs: Vec<(String, Val)>) -> Result<Server, Error> {
    let place = format!("mcp_client.{name}");
    let place = place.as_str();
    if name.is_empty() || name.len() > 32 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(refuse(place, "needs a name of at most 32 letters, digits, _ or -"));
    }
    let mut server = Server {
        name: name.to_owned(),
        url: String::new(),
        token: None,
        tenant: None,
        permission: String::new(),
        reads: Vec::new(),
        writes: Vec::new(),
        agreed: Vec::new(),
        private: false,
        timeout: Duration::from_secs(10),
        max_answer: 64 * 1024,
        ca: None,
    };
    for (key, value) in pairs {
        match key.as_str() {
            "kind" => {}
            "url" => server.url = settings::text(place, "url", value)?,
            "token" => server.token = Some(settings::text(place, "token", value)?),
            "tenant" => server.tenant = Some(settings::text(place, "tenant", value)?),
            "permission" => server.permission = settings::text(place, "permission", value)?,
            "tools" => server.reads = names(place, "tools", value)?,
            "writes" => server.writes = names(place, "writes", value)?,
            "agreed" => server.agreed = agreements(place, value)?,
            "private" => server.private = settings::bool(place, "private", &value)?,
            "timeout" => server.timeout = Duration::from_secs(settings::int(place, &key, &value, 1..=30)? as u64),
            "max_answer" => server.max_answer = settings::int(place, &key, &value, 1024..=262_144)? as usize,
            "ca" => server.ca = Some(settings::text(place, "ca", value)?.into()),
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
    let plain = server.private && server.url.starts_with("http://");
    if plain && !this_computer(&server.url) {
        return Err(refuse(place, "url may be http:// only to this computer, such as http://127.0.0.1; else use https://"));
    }
    if !(https || plain) || server.url.contains(['?', '#', '@', ' ']) {
        return Err(refuse(place, "url must be https://... without a query or a user"));
    }
    if server.permission.is_empty() {
        return Err(refuse(place, "needs permission = \"...\": who may use these tools"));
    }
    let total = server.reads.len() + server.writes.len();
    if total == 0 || total > MOST_TOOLS {
        return Err(refuse(place, format_args!("tools and writes name from 1 to {MOST_TOOLS} tools together")));
    }
    if server.reads.iter().any(|tool| server.writes.contains(tool)) {
        return Err(refuse(place, "a tool is in tools and in writes. Keep one"));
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

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self::default();
        // The keys of the section that are not the engine's.
        let mut others = Vec::new();
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "entries" => {
                    for (name, pairs) in settings::entries("mcp_client", value)? {
                        config.servers.push(server(&name, pairs)?);
                    }
                }
                _ => others.push(key),
            }
        }
        // The engine also sends each [mcp_client.NAME] as the key NAME of the section.
        if let Some(other) = others.iter().find(|key| !config.servers.iter().any(|server| server.name == **key)) {
            return Err(refuse(
                "mcp_client",
                format_args!("has {other}. A server is [mcp_client.NAME] with kind = \"mcp_client\""),
            ));
        }
        if config.servers.len() > MOST_SERVERS {
            return Err(refuse("mcp_client", format_args!("has more than {MOST_SERVERS} servers")));
        }
        Ok(config)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs("mcp_client", args)?)
    }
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
