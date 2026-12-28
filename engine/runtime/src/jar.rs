//! The session cookies of a route that takes them: which ones it reads, what
//! the handler writes, and what goes back to the browser.
//!
//! The values are only carried here. The host opens and seals them.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::header::{CACHE_CONTROL, ORIGIN, SET_COOKIE};
use http::{HeaderMap, HeaderValue, Method};
use v2_core::Response;
use v2_core::cookies::has_cookie;
use v2_security::{Origins, cookie_value};

/// What a route knows of its session cookies.
pub(crate) struct CookieNames {
    names: Box<[Box<str>]>,
    /// The websites that may write: this server and `[cors] origins`.
    origins: Arc<Origins>,
}

impl CookieNames {
    pub(crate) fn new(names: &[String], origins: Arc<Origins>) -> Self {
        Self {
            names: names.iter().map(|name| name.as_str().into()).collect(),
            origins,
        }
    }

    /// True when the request must be answered with 403: a write that carries a
    /// cookie, or that names a website, comes from one that may make it. A browser
    /// leaves a `SameSite` cookie out of the form of another website, but it would
    /// keep the new cookie of the answer in place of the user's.
    pub(crate) fn refuses(&self, method: &Method, headers: &HeaderMap) -> bool {
        if *method == Method::GET || *method == Method::HEAD {
            return false;
        }
        let asked = headers.contains_key(ORIGIN) || self.names.iter().any(|name| has_cookie(headers, name));
        asked && !self.origins.allows(headers)
    }

    /// The jar of one request. A cookie that was sent twice counts as none.
    pub(crate) fn jar(&self, headers: &HeaderMap) -> Arc<Jar> {
        let sent = |name: &str| cookie_value(headers, name).ok().flatten().map(Box::from);
        Arc::new(Jar {
            sent: self.names.iter().map(|name| sent(name)).collect(),
            written: Mutex::new(Written { lines: vec![None; self.names.len()], end: End::Open }),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Open,
    /// The handler succeeded: what it saved goes out.
    Kept,
    Dropped,
}

struct Written {
    /// The `Set-Cookie` of each name. The last one counts.
    lines: Vec<Option<HeaderValue>>,
    end: End,
}

/// The session cookies of one request.
pub struct Jar {
    sent: Box<[Option<Box<[u8]>>]>,
    written: Mutex<Written>,
}

/// The values are never shown.
impl fmt::Debug for Jar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Jar({} cookies)", self.sent.len())
    }
}

impl Jar {
    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The value that came with the request, by the place of the name.
    pub fn sent(&self, at: usize) -> Option<&[u8]> {
        self.sent.get(at)?.as_deref()
    }

    /// Sets what the answer says of the cookie `at`. False: the request has
    /// ended, so nothing can be written any more.
    pub fn put(&self, at: usize, line: HeaderValue) -> bool {
        let mut written = self.written();
        if written.end != End::Open {
            return false;
        }
        match written.lines.get_mut(at) {
            Some(place) => {
                *place = Some(line);
                true
            }
            None => false,
        }
    }

    /// The handler has ended. `keep`: it succeeded, after its commit.
    pub fn end(&self, keep: bool) {
        let mut written = self.written();
        if written.end == End::Open {
            written.end = if keep { End::Kept } else { End::Dropped };
        }
    }

    /// Puts the cookies on the answer. It belongs to one browser, so no cache
    /// keeps it unless the app says otherwise.
    pub(crate) fn finish(&self, response: &mut Response) {
        if !response.headers.iter().any(|(name, _)| *name == CACHE_CONTROL) {
            response.headers.push((CACHE_CONTROL, HeaderValue::from_static("private, no-store")));
        }
        if response.status.is_client_error() || response.status.is_server_error() {
            return;
        }
        let written = self.written();
        if written.end == End::Kept {
            let lines = written.lines.iter().flatten();
            response.headers.extend(lines.map(|line| (SET_COOKIE, line.clone())));
        }
    }
}

#[cfg(test)]
mod tests {
    use http::StatusCode;

    use super::*;

    fn names() -> CookieNames {
        let origins = Arc::new(Origins::new(&[]));
        CookieNames::new(&["__Host-s-cart".to_owned(), "__Host-s-look".to_owned()], origins)
    }

    fn headers(cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("cookie", HeaderValue::from_str(cookie).unwrap());
        headers
    }

    fn set_cookies(response: &Response) -> Vec<&str> {
        let found = response.headers.iter().filter(|(name, _)| *name == SET_COOKIE);
        found.map(|(_, value)| value.to_str().unwrap()).collect()
    }

    #[test]
    fn only_the_last_line_of_a_kept_success_goes_out() {
        let sent = headers("__Host-s-cart=abc; __Host-s-look=x; __Host-s-look=y");
        for (keep, status, wanted) in [
            (true, StatusCode::OK, vec!["two"]),
            (true, StatusCode::FORBIDDEN, vec![]),
            (false, StatusCode::OK, vec![]),
        ] {
            let jar = names().jar(&sent);
            assert_eq!((jar.sent(0), jar.sent(1)), (Some(&b"abc"[..]), None));
            assert!(jar.put(0, HeaderValue::from_static("one")));
            assert!(jar.put(0, HeaderValue::from_static("two")));
            jar.end(keep);
            assert!(!jar.put(1, HeaderValue::from_static("late")));
            let mut response = Response::empty(status);
            jar.finish(&mut response);
            assert_eq!(set_cookies(&response), wanted, "{keep} {status}");
            assert!(response.headers.iter().any(|(name, _)| *name == CACHE_CONTROL));
        }
    }

    #[test]
    fn a_write_with_one_of_the_cookies_needs_an_allowed_origin() {
        let found = headers("__Host-s-look=1");
        assert!(names().refuses(&Method::POST, &found));
        assert!(!names().refuses(&Method::GET, &found));
        assert!(!names().refuses(&Method::POST, &headers("other=1")));
        // The form of another website comes without the cookie, and would replace it.
        let mut foreign = headers("other=1");
        foreign.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert!(names().refuses(&Method::POST, &foreign));
        assert!(!names().refuses(&Method::GET, &foreign));
    }
}
