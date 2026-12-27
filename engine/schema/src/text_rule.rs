//! Rules of a text beyond its length: an e-mail address, a URL, a pattern.
//!
//! A pattern uses the `regex` crate, which never backtracks: its time grows with
//! the length of the text, whatever the pattern is.

use std::collections::HashMap;
use std::net::Ipv6Addr;
use std::sync::{Arc, LazyLock, Mutex};

use regex::{Regex, RegexBuilder};

use crate::types::Fault;

/// Longest compiled pattern, in bytes. A larger one is refused at startup.
const MAX_COMPILED: usize = 1 << 20;

/// Each pattern is compiled once. Only programmers write patterns, so there are few.
static PATTERNS: LazyLock<Mutex<HashMap<String, Regex>>> = LazyLock::new(Mutex::default);

#[derive(Debug)]
pub struct TextRule {
    format: Option<Format>,
    pattern: Option<Regex>,
}

#[derive(Debug)]
enum Format {
    Email,
    /// The allowed schemes.
    Url(Vec<String>),
}

impl TextRule {
    /// `format` is "", "email" or "url". No rule at all gives `None`.
    pub fn new(
        format: &str,
        schemes: Vec<String>,
        pattern: &str,
    ) -> Result<Option<Arc<Self>>, String> {
        let format = match format {
            "" => None,
            "email" => Some(Format::Email),
            "url" if !schemes.is_empty() && schemes.iter().all(|s| is_scheme(s)) => {
                Some(Format::Url(schemes))
            }
            "url" => return Err("a URL needs schemes in small letters, such as https".into()),
            other => return Err(format!("unknown text format {other}")),
        };
        let pattern = match pattern {
            "" => None,
            pattern => Some(compile(pattern)?),
        };
        let some = format.is_some() || pattern.is_some();
        Ok(some.then(|| Arc::new(Self { format, pattern })))
    }

    /// Adds what the rule says to a JSON Schema of the text.
    pub(crate) fn describe(&self, schema: &mut serde_json::Map<String, serde_json::Value>) {
        match &self.format {
            Some(Format::Email) => drop(schema.insert("format".into(), "email".into())),
            Some(Format::Url(_)) => drop(schema.insert("format".into(), "uri".into())),
            None => {}
        }
        if let Some(pattern) = &self.pattern {
            // Compiled with the anchors of Rust; JSON Schema has its own.
            let text = pattern.as_str();
            let inner = text.strip_prefix(r"\A").and_then(|text| text.strip_suffix(r"\z"));
            schema.insert("pattern".into(), format!("^{}$", inner.unwrap_or(text)).into());
        }
    }

    pub(crate) fn check(&self, text: &str) -> Result<(), Fault> {
        match &self.format {
            Some(Format::Email) if !is_email(text) => {
                return Err(Fault::new("email", "must be an e-mail address"));
            }
            Some(Format::Url(schemes)) if !is_url(text, schemes) => {
                let schemes = schemes.join(":// or ");
                return Err(Fault::new("url", format!("must be a URL that starts with {schemes}://")));
            }
            _ => {}
        }
        match &self.pattern {
            Some(pattern) if !pattern.is_match(text) => {
                Err(Fault::new("pattern", "does not have the expected form"))
            }
            _ => Ok(()),
        }
    }

    pub fn fits(&self, text: &str) -> bool {
        self.check(text).is_ok()
    }
}

/// The whole text must match, so a rule cannot be passed by a part of the text.
fn compile(pattern: &str) -> Result<Regex, String> {
    let mut known = PATTERNS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = known.get(pattern) {
        return Ok(found.clone());
    }
    let build = |text: &str| {
        RegexBuilder::new(text)
            .size_limit(MAX_COMPILED)
            .build()
            .map_err(|e| e.to_string())
    };
    // Alone first: `a)|(b` must not close the group that anchors it.
    build(pattern)?;
    let whole = build(&format!(r"\A(?:{pattern})\z"))?;
    known.insert(pattern.to_string(), whole.clone());
    Ok(whole)
}

/// `name@host.tld` in ASCII, with the usual limits of 64 and 254 bytes.
fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.rsplit_once('@') else {
        return false;
    };
    let atom = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b);
    text.len() <= 254
        && local.len() <= 64
        && local
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(atom))
        && domain.contains('.')
        && domain.split('.').all(is_label)
}

fn is_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_scheme(scheme: &str) -> bool {
    scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+-.".contains(&b))
}

/// `scheme://host[:port]...`. A user name before the host, spaces and backslashes
/// are refused: programs do not agree on what they mean.
fn is_url(text: &str, schemes: &[String]) -> bool {
    if text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    if !schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host_ok, port) = match authority.strip_prefix('[') {
        Some(six) => match six.split_once(']') {
            Some((host, after)) => (host.parse::<Ipv6Addr>().is_ok(), after),
            None => return false,
        },
        None => {
            let at = authority.find(':').unwrap_or(authority.len());
            let host = &authority[..at];
            let allowed = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
            let ok = !host.is_empty() && host.bytes().all(allowed);
            (ok, &authority[at..])
        }
    };
    host_ok
        && (port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()))
}
