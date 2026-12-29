//! A response: status, headers and a body that is read in pieces, with limits.

use std::fmt;

use crate::body::Body;

/// The most headers kept from a response. More are dropped.
const MAX_HEADERS: usize = 100;
/// The longest value of a header kept. Longer values are dropped.
const MAX_VALUE: usize = 8192;

/// A response whose headers have come. The body is still to be read.
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Body,
}

impl Response {
    pub(crate) fn new(status: u16, headers: &http::HeaderMap, body: Body) -> Self {
        let headers = headers
            .iter()
            .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned())))
            .filter(|(_, value)| value.len() <= MAX_VALUE)
            .take(MAX_HEADERS)
            .collect();
        Self { status, headers, body }
    }

    /// The status code, for example 200.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The first value of a header, by lower-case name. Values that are not text are not kept.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// The body. Read it with `read_all` or `next_piece`.
    pub fn body(&mut self) -> &mut Body {
        &mut self.body
    }

    /// The body, taken to be read on its own.
    #[must_use]
    pub fn into_body(self) -> Body {
        self.body
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Response({}, {} headers)", self.status, self.headers.len())
    }
}
