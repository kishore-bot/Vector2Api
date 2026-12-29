//! The engine supplies bearer credentials separately from public settings.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::send::{Policy, check_base};

pub struct Profiles(pub(crate) HashMap<String, Profile>);

pub(crate) struct Profile {
    pub base: String,
    pub bearer: Option<String>,
    pub policy: Policy,
}

impl Settings for Profiles {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let entries = args.entries()?;
        if !(1..=64).contains(&entries.len()) {
            return Err(bad("configure 1 to 64 [http.NAME] profiles"));
        }
        let mut profiles = HashMap::new();
        for (name, entry) in entries {
            let place = if name.is_empty() { "http".into() } else { format!("http.{name}") };
            let profile = read(&place, settings::pairs(&place, entry)?)?;
            if profiles.insert(name.to_owned(), profile).is_some() {
                return Err(bad("use each HTTP profile name only once"));
            }
        }
        Ok(Self(profiles))
    }
}

fn bad(message: &'static str) -> Error {
    Error::refused("bad_settings", message)
}

fn host(text: &str) -> bool {
    text.parse::<IpAddr>().is_ok() || (text.len() <= 253 && text.split('.').all(|part| {
        (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }))
}

fn read(place: &str, items: Vec<(String, Val)>) -> Result<Profile, Error> {
    let mut base = None;
    let mut bearer = None;
    let mut policy = Policy {
        timeout: Duration::from_secs(10),
        max_response_bytes: 1 << 20,
        max_inflight: 16,
        max_redirects: 3,
        retries: 0,
        allow_private_hosts: Vec::new(),
    };
    for (key, value) in items {
        match key.as_str() {
            "base" => base = Some(settings::text(place, &key, value)?),
            "bearer" => {
                let token = settings::text(place, &key, value)?;
                if token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(bad("store a bearer token of at most 8192 visible ASCII characters"));
                }
                bearer = Some(token);
            }
            "timeout_ms" => {
                let ms = settings::int(place, &key, &value, 1..=300_000)?;
                policy.timeout = Duration::from_millis(ms as u64);
            }
            "max_response_bytes" => policy.max_response_bytes = settings::int(place, &key, &value, 1..=16_777_216)? as usize,
            "max_inflight" => policy.max_inflight = settings::int(place, &key, &value, 1..=256)? as usize,
            "max_redirects" => policy.max_redirects = settings::int(place, &key, &value, 0..=20)? as u8,
            "retries" => policy.retries = settings::int(place, &key, &value, 0..=10)? as u8,
            "allow_private_hosts" => {
                let names = settings::texts(place, &key, value)?;
                if names.len() > 64 || !names.iter().all(|name| host(name)) {
                    return Err(bad("allow_private_hosts takes at most 64 exact hosts without ports or wildcards"));
                }
                policy.allow_private_hosts = names;
            }
            _ => return Err(bad("unknown HTTP setting. Check the keys in docs/http.md")),
        }
    }
    let base = base.ok_or_else(|| bad("set base in each HTTP profile"))?;
    check_base(&base)?;
    let uri = base.parse::<http::Uri>().map_err(|_| bad("set base to an HTTPS address"))?;
    if uri.scheme_str() == Some("http") {
        let name = uri.host().unwrap_or_default().trim_matches(['[', ']']);
        let local = name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !local || bearer.is_some() || !policy.allow_private_hosts.iter().any(|h| h.eq_ignore_ascii_case(name)) {
            return Err(bad("use HTTPS. Plain HTTP requires an explicitly allowed loopback host and no bearer"));
        }
    }
    Ok(Profile { base, bearer, policy })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_checked_before_open() {
        for (key, max) in [("timeout_ms", 300_000), ("max_response_bytes", 16_777_216),
            ("max_inflight", 256), ("max_redirects", 20), ("retries", 10)] {
            for value in [-1, max, max + 1] {
                let result = read("http", vec![("base".into(), Val::from("https://example.org")), (key.into(), Val::Int(value))]);
                assert_eq!(result.is_ok(), value == max);
            }
        }
    }

    #[test]
    fn no_wildcards_or_plain_credentials() {
        for value in ["*", "*.example.org", "localhost:80", "a/b", ""] {
            assert!(!host(value));
        }
        let mut items = vec![("base".into(), Val::from("http://127.0.0.1"))];
        assert!(read("http", items.clone()).is_err());
        items.push(("allow_private_hosts".into(), Val::List(vec![Val::from("127.0.0.1")])));
        assert!(read("http", items.clone()).is_ok());
        items.push(("bearer".into(), Val::Text("x".repeat(20))));
        assert!(read("http", items).is_err());
    }
}
