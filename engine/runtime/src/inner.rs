//! A call from a module to a route of the app (`engine.call/1`). It takes the same
//! checks as a request from outside, in the same order and from the same code, for
//! a caller that the engine verified before.
//!
//! It takes no place of the tenant: the request that asks already holds one for the
//! same tenant, and a second one could wait for it. The rates count, else a loop in
//! a module would go around them.

use std::borrow::Cow;
use std::sync::Arc;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use v2_core::error::{error_response, too_many};
use v2_core::{Error, Response};
use v2_security::{Access, Identity};

use crate::admission::{Holds, assemble, body_type, pacing, values_or_refusal};
use crate::app::App;
use crate::grant::permitted;
use crate::request::{Call, Head};
use crate::route::{Bearer, Route};

/// The parts of the request that a module call makes from its input.
pub struct InnerParts {
    /// The path values in the order of the path, not encoded.
    pub path: Vec<Box<str>>,
    /// The query string, encoded.
    pub query: String,
    /// The JSON body, or nothing.
    pub body: Vec<u8>,
    /// Header names and values, for a route that reads headers or cookies.
    pub headers: Vec<(String, String)>,
}

impl App {
    /// Checks a call from a module to route `index`, as a request from outside would
    /// be checked. `identity` is the verified caller of the request that asks, or None.
    /// `parts` is asked only when the caller may use the route, so a refusal says
    /// nothing about its parameters. The result goes to `App::run`.
    ///
    /// The gate of the route is taken as a try, never a wait.
    ///
    /// # Errors
    /// The same refusals as a request from outside, with the same codes. A stream
    /// route, and input that is not one object, give a 422.
    pub fn admit_inner(
        &self,
        index: usize,
        identity: Option<Arc<Identity>>,
        parts: impl FnOnce() -> Result<InnerParts, String>,
    ) -> Result<(Call, Bytes), Response> {
        self.admit_module(index, identity, false, parts)
    }

    /// The same checks for a stream route, which a module reads as a flow
    /// (`engine.open/1`). A route that answers once is refused.
    ///
    /// # Errors
    /// The refusals of [`App::admit_inner`].
    pub fn admit_inner_stream(
        &self,
        index: usize,
        identity: Option<Arc<Identity>>,
        parts: impl FnOnce() -> Result<InnerParts, String>,
    ) -> Result<(Call, Bytes), Response> {
        self.admit_module(index, identity, true, parts)
    }

    /// Whether `identity` may call route `index`, as far as that is known without
    /// input: the login, `allow=` and the age of the login, not guards. It counts
    /// no rate and takes no place, so a module asks it before it reads a message.
    ///
    /// # Errors
    /// The refusal that [`App::admit_inner`] would give.
    pub fn may_call(&self, index: usize, identity: Option<Arc<Identity>>) -> Result<(), Response> {
        let route = self.routes.get(index).ok_or_else(|| Response::from(Error::NotFound))?;
        self.module_caller(route, identity).map(|_| ())
    }

    /// The caller of a module call, and its access.
    fn module_caller(
        &self,
        route: &Route,
        identity: Option<Arc<Identity>>,
    ) -> Result<(Option<Arc<Identity>>, Option<Access>), Response> {
        Ok(match (&route.auth, identity) {
            (None, _) => (None, None),
            (Some(Bearer::Identity(_)), Some(identity)) => {
                let access = permitted(route, &identity, self.clock)?;
                (Some(identity), access)
            }
            (Some(Bearer::Identity(_)), None) if route.optional => (None, None),
            (Some(Bearer::Identity(_)), None) => return Err(Response::from(Error::UnknownCaller)),
            (Some(Bearer::Fixed(_)), _) => {
                return Err(refuse("a module cannot call a route that takes a numbered caller"));
            }
        })
    }

    fn admit_module(
        &self,
        index: usize,
        identity: Option<Arc<Identity>>,
        stream: bool,
        parts: impl FnOnce() -> Result<InnerParts, String>,
    ) -> Result<(Call, Bytes), Response> {
        let route = self.routes.get(index).ok_or_else(|| Response::from(Error::NotFound))?;
        if route.streams != stream {
            return Err(refuse(match stream {
                true => "this route answers once. Call it, do not open it as a stream",
                false => "this route is a stream, which a module cannot call",
            }));
        }
        let (identity, access) = self.module_caller(route, identity)?;
        if let (Some(tenants), Some(identity)) = (&route.tenants, &identity) {
            tenants
                .take_rate_named(&identity.tenant)
                .map_err(|wait| too_many(wait.0))?;
        }
        let mut permits = [None, None, None];
        for (at, gate) in [&route.outer_gate, &route.gate].into_iter().enumerate() {
            if let Some(gate) = gate {
                permits[at + 1] = Some(gate.enter().ok_or_else(|| Response::from(Error::Busy))?);
            }
        }
        let parts = parts().map_err(|message| refuse(&message))?;
        let mut headers = HeaderMap::new();
        if route.body_type.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        for (name, value) in &parts.headers {
            let read = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(value.as_bytes()));
            let (Ok(name), Ok(value)) = read else {
                return Err(refuse(&format!("the value for {name} cannot stand in a header")));
            };
            headers.append(name, value);
        }
        // An idempotency key means one request, so its line needs the values.
        let path = match route.keyed && !parts.path.is_empty() {
            true => Cow::Owned(filled(&route.path, &parts.path)),
            false => Cow::Borrowed(&*route.path),
        };
        let head = Head {
            method: &route.method,
            path: &path,
            query: &parts.query,
            headers: &headers,
            peer: None,
        };
        let (values, refusal) = values_or_refusal(route, &head, parts.path, None, None)?;
        body_type(route, &head)?;
        let (adaptive_permit, rate_check) = pacing(route, None, identity.as_deref(), None)?;
        let holds = Holds {
            proven: None,
            caller: None,
            identity,
            access,
            permits,
            adaptive_permit,
            rate_check,
            client: None,
        };
        let mut call = assemble(index, route, &head, None, holds, values);
        call.refusal = refusal;
        Ok((call, Bytes::from(parts.body)))
    }
}

impl App {
    /// The number of the route that a request of `method` and `path` would reach.
    #[must_use]
    pub fn number_of(&self, method: &str, path: &str) -> Option<usize> {
        let method = Method::from_bytes(method.as_bytes()).ok()?;
        let (methods, _) = self.router.find(path)?;
        methods.find(&method)
    }
}

/// `path` with the values where its `{name}` parts stand. What separates parts
/// is encoded, so different values never give one text.
fn filled(path: &str, values: &[Box<str>]) -> String {
    let mut values = values.iter();
    let filled = path.split('/').map(|part| match part.starts_with('{') {
        true => values.next().map_or_else(
            || part.to_owned(),
            |value| value.replace('%', "%25").replace('/', "%2F").replace('?', "%3F"),
        ),
        false => part.to_owned(),
    });
    filled.collect::<Vec<_>>().join("/")
}

/// A refusal that the module may show: a 422 with the given words.
fn refuse(message: &str) -> Response {
    error_response(StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION", message, &[])
}
