//! `[cors]`: which websites may call the app, and the headers that say so.
//!
//! Everything is made once at startup. An answer gets clones of prepared values,
//! and the request's own `Origin` when it is listed.

use http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, ACCESS_CONTROL_MAX_AGE,
    ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, ORIGIN, VARY,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method};

use crate::origin::one_header;
use crate::vary::add_vary;

const NOT_ORIGIN: &str = "This origin is not allowed by [cors].";
const NOT_METHOD: &str = "This method is not allowed by [cors].";
const NOT_HEADER: &str = "A requested header is not allowed by [cors].";
/// Most headers that one preflight may ask for.
const MAX_REQUESTED: usize = 32;

/// The values of `[cors]`, already checked: exact lower-case origins, or `*`
/// alone without credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsRules {
    pub origins: Vec<String>,
    pub methods: Vec<String>,
    /// Lower case.
    pub headers: Vec<String>,
    pub expose: Vec<String>,
    pub credentials: bool,
    pub max_age: u32,
}

pub struct Cors {
    origins: Box<[Box<str>]>,
    any: bool,
    methods: Box<[Box<str>]>,
    headers: Box<[Box<str>]>,
    allow_methods: HeaderValue,
    expose: Option<HeaderValue>,
    credentials: bool,
    max_age: HeaderValue,
}

/// The headers that only the answer to a preflight has.
pub type Preflight = Vec<(HeaderName, HeaderValue)>;

impl Cors {
    /// `None` when a value cannot be a header, which the check of the settings prevents.
    pub fn new(rules: CorsRules) -> Option<Self> {
        let any = rules.origins.iter().any(|origin| origin == "*");
        let value = |text: String| HeaderValue::from_str(&text).ok();
        let boxed = |names: Vec<String>| names.into_iter().map(Into::into).collect();
        Some(Self {
            any,
            allow_methods: value(rules.methods.join(", "))?,
            expose: match rules.expose.is_empty() {
                true => None,
                false => Some(value(rules.expose.join(", "))?),
            },
            credentials: rules.credentials && !any,
            max_age: HeaderValue::from(rules.max_age),
            origins: boxed(rules.origins),
            methods: boxed(rules.methods),
            headers: boxed(rules.headers),
        })
    }

    /// A page of a listed website may send a DPoP proof and read what the server
    /// asks of the next one (RFC 9449, sections 7.1 and 8).
    pub fn for_dpop(&mut self) {
        if !self.headers.iter().any(|name| name.eq_ignore_ascii_case("dpop")) {
            self.headers = self.headers.iter().cloned().chain(["dpop".into()]).collect();
        }
        let shown = self.expose.as_ref().and_then(|value| value.to_str().ok()).unwrap_or("");
        let mut shown: Vec<&str> = shown.split(", ").filter(|name| !name.is_empty()).collect();
        for name in ["DPoP-Nonce", "WWW-Authenticate"] {
            if !shown.iter().any(|one| one.eq_ignore_ascii_case(name)) {
                shown.push(name);
            }
        }
        self.expose = HeaderValue::from_str(&shown.join(", ")).ok();
    }

    /// True when `origin` may get CORS headers. `null` never matches a list.
    fn allows(&self, origin: &[u8]) -> bool {
        self.any
            || self
                .origins
                .iter()
                .any(|listed| listed.as_bytes().eq_ignore_ascii_case(origin))
    }

    /// The headers of an answer to a request with this `Origin` (`None` when it
    /// sent none, or more than one). An answer that names its own
    /// `Access-Control-Allow-Origin` is left as it is.
    pub fn answer(&self, origin: Option<&HeaderValue>, headers: &mut Vec<(HeaderName, HeaderValue)>) {
        if headers.iter().any(|(name, _)| *name == ACCESS_CONTROL_ALLOW_ORIGIN) {
            return;
        }
        let allowed = if self.any {
            // The same for every request, so no cache has to keep one per origin.
            HeaderValue::from_static("*")
        } else {
            // The answer depends on Origin, also when it gets no header for it.
            add_vary(headers, "origin", HeaderValue::from_static("Origin"));
            match origin.filter(|origin| self.allows(origin.as_bytes())) {
                Some(origin) => origin.clone(),
                None => return,
            }
        };
        headers.push((ACCESS_CONTROL_ALLOW_ORIGIN, allowed));
        if self.credentials {
            let yes = HeaderValue::from_static("true");
            headers.push((ACCESS_CONTROL_ALLOW_CREDENTIALS, yes));
        }
        if let Some(expose) = &self.expose {
            headers.push((ACCESS_CONTROL_EXPOSE_HEADERS, expose.clone()));
        }
    }

    /// For a preflight: its own headers, or the message of the 403. The headers
    /// of `answer` are added to both, as to every answer.
    pub fn preflight(&self, headers: &HeaderMap) -> Result<Preflight, &'static str> {
        let origin = one_header(headers, ORIGIN);
        if !origin.is_some_and(|origin| self.allows(origin.as_bytes())) {
            return Err(NOT_ORIGIN);
        }
        let method = one_header(headers, ACCESS_CONTROL_REQUEST_METHOD);
        if !method.is_some_and(|method| {
            self.methods
                .iter()
                .any(|allowed| allowed.as_bytes() == method.as_bytes())
        }) {
            return Err(NOT_METHOD);
        }
        let asked = self.asked_headers(headers)?;
        let mut out = Vec::with_capacity(4);
        out.push((ACCESS_CONTROL_ALLOW_METHODS, self.allow_methods.clone()));
        if !asked.is_empty() {
            let value = HeaderValue::from_str(&asked).map_err(|_| NOT_HEADER)?;
            out.push((ACCESS_CONTROL_ALLOW_HEADERS, value));
        }
        out.push((ACCESS_CONTROL_MAX_AGE, self.max_age.clone()));
        let request = "Access-Control-Request-Method, Access-Control-Request-Headers";
        out.push((VARY, HeaderValue::from_static(request)));
        Ok(out)
    }

    /// The asked headers, lower case, when every one is allowed.
    fn asked_headers(&self, headers: &HeaderMap) -> Result<String, &'static str> {
        let mut found = String::new();
        let mut count = 0;
        for line in headers.get_all(ACCESS_CONTROL_REQUEST_HEADERS) {
            let line = line.to_str().map_err(|_| NOT_HEADER)?;
            for name in line.split(',').map(str::trim).filter(|name| !name.is_empty()) {
                count += 1;
                let allowed = self.headers.iter().find(|h| h.eq_ignore_ascii_case(name));
                let Some(allowed) = allowed.filter(|_| count <= MAX_REQUESTED) else {
                    return Err(NOT_HEADER);
                };
                if !found.is_empty() {
                    found.push_str(", ");
                }
                found.push_str(allowed);
            }
        }
        Ok(found)
    }
}

/// A browser asks this before a request that a page may not send unasked.
pub fn is_preflight(method: &Method, headers: &HeaderMap) -> bool {
    *method == Method::OPTIONS
        && headers.contains_key(ORIGIN)
        && headers.contains_key(ACCESS_CONTROL_REQUEST_METHOD)
}

#[cfg(test)]
mod tests;
