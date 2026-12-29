//! Web settings decided at startup. An app without answer processing pays one check.

mod accept;
mod compress;
mod languages;
mod version;

use std::sync::Arc;

use http::header::{ACCESS_CONTROL_REQUEST_METHOD, ORIGIN};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use v2_core::Response;
use v2_core::error::error_response;
use v2_router::Origin;
use v2_security::{Cors, CorsRules, WriteRule, is_preflight, one_header};

pub use accept::{Accepted, Coding};
pub use compress::{Compression, Encoded, Encoder, PendingEncode};
pub use languages::{LanguageCatalog, Languages};
pub use version::Version;
pub(crate) use version::gone as gone_version;

use crate::app::App;
use crate::route::Route;

/// The methods a browser may use when `[cors] methods` is not set, as in 1.0.0.
const METHODS: [&str; 7] = ["GET", "HEAD", "QUERY", "POST", "PUT", "PATCH", "DELETE"];
const FORBIDDEN: &str = "E_FORBIDDEN";

/// What the last step of an answer needs from the head of its request.
#[derive(Debug)]
pub struct Asked {
    /// The one `Origin`, kept only with `[cors]`.
    pub(crate) origin: Option<HeaderValue>,
    /// Read only with `[compression]`.
    pub(crate) accept: Accepted,
    /// `Accept-Language`, read only with several languages.
    language: Option<HeaderValue>,
    pub(crate) head: bool,
    preflight: bool,
}

impl Asked {
    /// A preflight of an app with `[cors]`. It goes to the app, also on a path
    /// that a protocol takes.
    pub fn is_preflight(&self) -> bool {
        self.preflight
    }
}

impl App {
    /// The methods of `[cors]` when the file names none: the usual ones, and any
    /// other that a route has.
    pub fn route_methods(&self) -> Vec<String> {
        let mut found: Vec<String> = METHODS.map(String::from).to_vec();
        for route in &self.routes {
            let method = route.method.as_str();
            if route.method != Method::OPTIONS && !found.iter().any(|one| one == method) {
                found.push(method.into());
            }
        }
        found
    }

    /// The request headers of `[cors]` when the file names none.
    pub fn route_headers(&self) -> Vec<String> {
        let mut found = vec!["content-type".into(), "authorization".into()];
        if self.routes.iter().any(|route| route.keyed) {
            found.push("idempotency-key".into());
        }
        for route in &self.routes {
            for param in route.query.head() {
                if let Origin::Header(name) = param.origin()
                    && !found.iter().any(|one| one == name.as_str())
                {
                    found.push(name.as_str().into());
                }
            }
        }
        found
    }

    /// CORS for every answer, and preflights answered before routing. None when a
    /// value cannot be a header.
    pub fn with_cors(mut self, rules: CorsRules) -> Option<Self> {
        self.cors = Some(Cors::new(rules)?);
        self.finish_web = true;
        Some(self)
    }

    /// Refuse writes that carry the session cookie from a foreign website.
    pub fn with_write_rule(mut self, rule: WriteRule) -> Self {
        self.writes = Some(rule);
        self
    }

    /// Compress answers that gain from it.
    pub fn with_compression(mut self, compression: Compression) -> Self {
        self.compression = Some(compression);
        self.finish_web = true;
        self
    }

    /// Select a language for HTTP answers and localize configured error messages.
    pub fn with_languages(mut self, languages: Arc<Languages>) -> Self {
        self.languages = Some(languages);
        self.finish_web = true;
        self
    }

    /// The answer to a preflight. It needs no route, caller or handler.
    pub(crate) fn preflight(&self, method: &Method, headers: &HeaderMap) -> Option<Response> {
        let cors = self.cors.as_ref()?;
        if !is_preflight(method, headers) {
            return None;
        }
        Some(match cors.preflight(headers) {
            Ok(own) => {
                let mut response = Response::empty(StatusCode::NO_CONTENT);
                response.headers = own;
                response
            }
            Err(message) => error_response(StatusCode::FORBIDDEN, FORBIDDEN, message, &[]),
        })
    }

    /// The 403 of 1.0.0 for a write from a website that may not.
    pub(crate) fn check_write(&self, route: &Route, method: &Method, headers: &HeaderMap) -> Result<(), Response> {
        let of_app = self.writes.as_ref().is_some_and(|rule| rule.refuses(method, headers));
        let of_route = route.jar.as_ref().is_some_and(|names| names.refuses(method, headers));
        match of_app || of_route {
            true => Err(error_response(StatusCode::FORBIDDEN, FORBIDDEN, "this website may not do that", &[])),
            false => Ok(()),
        }
    }

    pub(crate) fn asked_of(&self, method: &Method, headers: &HeaderMap) -> Option<Asked> {
        if !self.finish_web {
            return None;
        }
        let origin = match self.cors {
            Some(_) => one_header(headers, ORIGIN).cloned(),
            None => None,
        };
        let accept = match &self.compression {
            // A preflight has no body to compress.
            Some(one) if !headers.contains_key(ACCESS_CONTROL_REQUEST_METHOD) => {
                one.accepted(headers)
            }
            _ => Accepted::default(),
        };
        Some(Asked {
            origin,
            accept,
            language: self.languages.as_ref().and_then(|languages| languages.wanted(headers)),
            head: *method == Method::HEAD,
            preflight: self.cors.is_some() && is_preflight(method, headers),
        })
    }

    pub(crate) fn finish_answer(&self, asked: Asked, response: &mut Response) -> Option<PendingEncode> {
        if let Some(cors) = &self.cors {
            cors.answer(asked.origin.as_ref(), &mut response.headers);
        }
        if let Some(languages) = &self.languages {
            languages.finish(asked.language.as_ref(), response);
        }
        self.rewrap(response);
        self.compression.as_ref()?.decide(&asked, response)
    }
}

#[cfg(test)]
mod tests;
