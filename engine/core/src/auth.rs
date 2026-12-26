//! Who is calling, from a fixed token or a verified identity.

use http::header::{AUTHORIZATION, COOKIE, ORIGIN};
use http::{HeaderMap, Method};

use crate::error::Error;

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

/// The verified tenant, subject and permissions of one request.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub tenant: String,
    pub user_id: String,
    pub permissions: Vec<String>,
    /// For a credential that may do less than its owner, such as an API key:
    /// only these names count, whatever the token and the roles give.
    pub cap: Option<Vec<String>>,
}

/// Most permission names accepted for a caller.
pub const MAX_PERMISSIONS: usize = 64;

/// Permission names are nonempty and bounded, without whitespace or controls.
pub fn valid_permission(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Turns a bearer token into an owned identity, or refuses it.
pub trait IdentityAuthenticator: Send + Sync + 'static {
    fn verify(&self, token: &[u8]) -> Option<Identity>;

    /// Whether a refused token cannot be judged now. The client gets a 503, not a 401.
    fn unknown(&self, _token: &[u8]) -> bool {
        false
    }
}

/// Login by cookie: the cookie that holds the token, and the websites that may
/// send it with a request that changes something.
pub struct CookieLogin {
    pub name: Box<str>,
    pub origins: Vec<Box<str>>,
}

impl CookieLogin {
    /// The token of the cookie. A browser sends a cookie by itself, so every
    /// method that may write needs exactly one allowed `Origin`.
    pub(crate) fn token<'a>(
        &self,
        method: &Method,
        headers: &'a HeaderMap,
    ) -> Result<&'a [u8], Error> {
        let mut found = None;
        // HTTP/2 and HTTP/3 may send one cookie per header line.
        for line in headers.get_all(COOKIE) {
            for part in line.as_bytes().split(|&byte| byte == b';') {
                let part = part.trim_ascii();
                let value = part.strip_prefix(self.name.as_bytes());
                if let Some(value) = value.and_then(|rest| rest.strip_prefix(b"="))
                    && found.replace(value).is_some()
                {
                    return Err(Error::UnknownCaller);
                }
            }
        }
        let token = found
            .filter(|token| (1..=MAX_BEARER).contains(&token.len()))
            .ok_or(Error::UnknownCaller)?;
        // A browser leaves Origin out only for a read of its own site. A WebSocket
        // handshake is a GET with an Origin, so a named one is always checked.
        let mut origins = headers.get_all(ORIGIN).iter();
        let allowed = match origins.next() {
            None => method == Method::GET || method == Method::HEAD,
            Some(origin) => {
                origins.next().is_none()
                    && self
                        .origins
                        .iter()
                        .any(|known| known.as_bytes() == origin.as_bytes())
            }
        };
        if !allowed {
            return Err(Error::Forbidden);
        }
        Ok(token)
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
pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&[u8]> {
    const SCHEME: &[u8] = b"bearer ";
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?.as_bytes();
    if values.next().is_some()
        || !(SCHEME.len() + 1..=SCHEME.len() + MAX_BEARER).contains(&value.len())
    {
        return None;
    }
    let (scheme, token) = value.split_at(SCHEME.len());
    scheme.eq_ignore_ascii_case(SCHEME).then_some(token)
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn a_cookie_writes_only_from_an_allowed_origin() {
        let login = CookieLogin {
            name: "__Host-access".into(),
            origins: vec!["https://a.example".into()],
        };
        let ask = |method, pairs: &[(&'static str, &'static str)]| {
            login.token(&method, &headers(pairs)).map(<[u8]>::to_vec)
        };
        let cookie = ("cookie", "x=1; __Host-access=abc");
        let good = ("origin", "https://a.example");
        assert_eq!(ask(Method::GET, &[cookie]), Ok(b"abc".to_vec()));
        assert_eq!(ask(Method::POST, &[cookie, good]), Ok(b"abc".to_vec()));
        assert_eq!(ask(Method::POST, &[cookie]), Err(Error::Forbidden));
        let foreign = [cookie, ("origin", "https://b.example")];
        assert_eq!(ask(Method::GET, &foreign), Err(Error::Forbidden));
        for bad in ["null", "https://b.example", "https://a.example.evil"] {
            let pairs = [cookie, ("origin", bad)];
            assert_eq!(ask(Method::DELETE, &pairs), Err(Error::Forbidden));
        }
        let twice = [cookie, good, good];
        assert_eq!(ask(Method::POST, &twice), Err(Error::Forbidden));
        let two = [cookie, ("cookie", "__Host-access=def"), good];
        assert_eq!(ask(Method::POST, &two), Err(Error::UnknownCaller));
        let other = [("cookie", "__Host-accessx=abc"), good];
        assert_eq!(ask(Method::POST, &other), Err(Error::UnknownCaller));
    }
}
