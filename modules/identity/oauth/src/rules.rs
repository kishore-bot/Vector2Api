//! The rules that need no database: addresses, scopes, proofs and codes.

use aws_lc_rs::{constant_time, digest, rand};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use v2_sdk::Error;

use crate::settings::{Client, KNOWN, OPENID};

/// `N` random bytes as base64url, for what only its holder may know.
pub(crate) fn token<const N: usize>() -> Result<String, Error> {
    let mut bytes = [0; N];
    rand::fill(&mut bytes).map_err(|_| Error::failed("random", "no random numbers"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The name of a new row: 32 hex digits.
pub(crate) fn name() -> Result<String, Error> {
    let mut bytes = [0; 16];
    rand::fill(&mut bytes).map_err(|_| Error::failed("random", "no random numbers"))?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What is stored of a code or a token.
pub(crate) fn hash(text: &str) -> String {
    hex(digest::digest(&digest::SHA256, text.as_bytes()).as_ref())
}

/// The name of a grant that a token may carry: who reads it cannot use the grant.
pub(crate) fn public(grant: &str) -> String {
    let mut name = hash(grant);
    name.truncate(32);
    name
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

/// A path of this app, which a browser cannot read as another website.
pub(crate) fn local(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= 512
        && path.bytes().all(|b| (0x21..0x7f).contains(&b) && !b"\\\"<>#".contains(&b))
}

/// An address where the answer for a client may go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Redirect {
    url: String,
    /// `http://127.0.0.1` or `http://[::1]`, and what follows the port: a program on the
    /// computer of the person takes the port that is free (RFC 8252, section 7.3).
    loopback: Option<(String, String)>,
}

/// Host part and the rest of an address of this computer.
fn loopback(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("http://")?;
    let at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(at);
    let name = if host.starts_with("[::1]") { "[::1]" } else { host.split(':').next()? };
    if name != "127.0.0.1" && name != "[::1]" {
        return None;
    }
    let port = &host[name.len()..];
    let good = port.is_empty() || port.strip_prefix(':').is_some_and(|port| port.parse::<u16>().is_ok_and(|port| port > 0));
    good.then(|| (name.to_owned(), path.to_owned()))
}

impl Redirect {
    pub(crate) fn read(url: &str) -> Result<Self, String> {
        let wrong = || "must be https, or http on 127.0.0.1 or [::1]".to_owned();
        if url.len() > 1024 || !url.bytes().all(|b| (0x21..0x7f).contains(&b) && !b"\\\"<>".contains(&b)) {
            return Err(format!("{url:?} has a sign that an address cannot have"));
        }
        if url.contains('#') {
            return Err(format!("{url} must not have a # part"));
        }
        if url.contains('*') {
            return Err(format!("{url}: write each address in full, without *"));
        }
        if let Some(rest) = url.strip_prefix("https://") {
            let host = rest.split(['/', '?']).next().unwrap_or_default();
            return match !host.is_empty() && !host.contains('@') {
                true => Ok(Self { url: url.to_owned(), loopback: None }),
                false => Err(wrong()),
            };
        }
        let loopback = loopback(url).ok_or_else(wrong)?;
        Ok(Self { url: url.to_owned(), loopback: Some(loopback) })
    }

    /// The same text, sign by sign. Only the port of an address of this computer may differ.
    pub(crate) fn takes(&self, asked: &str) -> bool {
        match &self.loopback {
            Some(own) => asked.bytes().all(|b| (0x21..0x7f).contains(&b) && !b"#\\\"<>".contains(&b)) && loopback(asked).as_ref() == Some(own),
            None => self.url == asked,
        }
    }
}

/// A name that may stand in a scope (RFC 6749, section 3.3).
pub(crate) fn scope_name(name: &str) -> bool {
    (1..=256).contains(&name.len()) && name.bytes().all(|b| (0x21..0x7f).contains(&b) && b != b'"' && b != b'\\')
}

/// What a client asks for, and may ask for. Nothing said: all of its permissions.
/// `None`: it asks for a name that it does not have.
pub(crate) fn scope_of(client: &Client, asked: Option<&str>) -> Option<Vec<String>> {
    let Some(asked) = asked.filter(|asked| !asked.is_empty()) else {
        return (!client.permissions.is_empty()).then(|| client.permissions.clone());
    };
    let mut scope: Vec<String> = Vec::new();
    for name in asked.split(' ').filter(|name| !name.is_empty()) {
        let person = client.tenant.is_none() && name == OPENID;
        if person || client.permissions.iter().any(|have| have == name) {
            if !scope.iter().any(|have| have == name) {
                scope.push(name.to_owned());
            }
        } else if !KNOWN.contains(&name) {
            return None;
        }
    }
    (!scope.is_empty()).then_some(scope)
}

/// What of an allowed scope the settings still give the client. The person allowed it
/// then; the developer may have taken it away since.
pub(crate) fn still(client: &Client, scope: &str) -> Vec<String> {
    let has = |name: &str| name == OPENID || client.permissions.iter().any(|have| have == name);
    scope.split(' ').filter(|name| has(name)).map(str::to_owned).collect()
}

/// A challenge of S256: 32 bytes in base64url.
pub(crate) fn challenge(text: &str) -> bool {
    text.len() == 43 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether the verifier fits the challenge (RFC 7636, section 4.6).
pub(crate) fn proves(verifier: &str, challenge: &str) -> bool {
    let fits = (43..=128).contains(&verifier.len())
        && verifier.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b));
    fits && same(&URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref()), challenge)
}

/// No vowels, so no words, and no signs that look alike (RFC 8628, section 6.1).
const SIGNS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";

/// A code that a person types: `WDJB-MJHT`.
pub(crate) fn user_code() -> Result<String, Error> {
    let mut code = String::new();
    while code.len() < 8 {
        let mut bytes = [0; 16];
        rand::fill(&mut bytes).map_err(|_| Error::failed("random", "no random numbers"))?;
        // 240 is the last multiple of 20: every sign is as likely as the others.
        code.extend(bytes.iter().filter(|byte| **byte < 240).map(|byte| char::from(SIGNS[usize::from(byte % 20)])));
    }
    code.truncate(8);
    code.insert(4, '-');
    Ok(code)
}

/// What the person typed, as the code was made: small letters, spaces and a missing dash
/// do not matter.
pub(crate) fn typed(text: &str) -> Option<String> {
    let mut code: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).take(9).collect();
    if code.len() != 8 || !code.bytes().all(|b| SIGNS.contains(&b)) {
        return None;
    }
    code.insert(4, '-');
    Some(code)
}
