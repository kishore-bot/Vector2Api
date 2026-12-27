//! A bearer token from a request, and a numbered list of fixed tokens.

use http::HeaderMap;
use http::header::AUTHORIZATION;

const MAX_BEARER: usize = 8192;

/// The verified caller of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    /// Position in the list of known callers.
    pub id: u32,
    pub tenant: u32,
}

/// Turns a bearer token into a caller, or refuses it.
pub trait Authenticator: Send + Sync + 'static {
    fn verify(&self, token: &[u8]) -> Option<Caller>;

    /// Whether a verified fixed caller has the named permission.
    fn permits(&self, _caller: Caller, _permission: &str) -> bool {
        false
    }

    /// Tenant, user and permission names of a verified caller, to find the caller's roles.
    fn member(&self, _caller: Caller) -> Option<(&str, &str, &[String])> {
        None
    }

    /// Stable quota account for a verified caller, when several tokens can represent one person.
    fn rate_subject(&self, _caller: Caller) -> Option<(&str, &str)> {
        None
    }
}

/// A fixed token list for tests and demos.
pub struct StaticTokens(Vec<(Box<[u8]>, Caller)>);

impl StaticTokens {
    pub fn new(tokens: &[(&str, Caller)]) -> Self {
        Self(
            tokens
                .iter()
                .map(|(token, caller)| (token.as_bytes().into(), *caller))
                .collect(),
        )
    }
}

impl Authenticator for StaticTokens {
    fn verify(&self, token: &[u8]) -> Option<Caller> {
        // Compares every entry in full, so timing does not reveal a prefix.
        let mut found = None;
        for (known, caller) in &self.0 {
            if same_bytes(known, token) {
                found = Some(*caller);
            }
        }
        found
    }
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The token of exactly one `Authorization: Bearer` header. Two headers are
/// refused, even when they are equal.
pub fn bearer_token(headers: &HeaderMap) -> Option<&[u8]> {
    of_scheme(headers, b"bearer ")
}

/// The same for `Authorization: DPoP` (RFC 9449, section 7.1).
pub fn dpop_token(headers: &HeaderMap) -> Option<&[u8]> {
    of_scheme(headers, b"dpop ")
}

fn of_scheme<'a>(headers: &'a HeaderMap, expected: &[u8]) -> Option<&'a [u8]> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?.as_bytes();
    if values.next().is_some() || !(expected.len() + 1..=expected.len() + MAX_BEARER).contains(&value.len()) {
        return None;
    }
    let (scheme, token) = value.split_at(expected.len());
    scheme.eq_ignore_ascii_case(expected).then_some(token)
}
