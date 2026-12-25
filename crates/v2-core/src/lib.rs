//! Vector2API core: routing, validation, auth and JSON. It does no I/O and
//! knows nothing about the network, so any transport can drive it.

pub mod access;
pub mod app;
pub mod auth;
mod client;
pub mod digest;
pub mod edge;
pub mod error;
mod etag;
pub mod json;
pub mod limits;
pub mod native;
pub mod profile;
pub mod pulse;
pub mod query;
pub mod route_limits;
mod router;
pub mod schema;
mod text_rule;

pub use access::{Access, AccessTable, Roles};
pub use app::{
    App, BodyRule, Broken, BuildError, Call, Head, IDEMPOTENCY_KEY, Keyed, MAX_KEY, Parts,
    RawRequest, Reply, Response, Route, Service, response_header,
};
pub use auth::{
    Authenticator, Caller, CookieLogin, Identity, IdentityAuthenticator, MAX_PERMISSIONS,
    StaticTokens, valid_permission,
};
pub use client::{Network, Proxies};
pub use error::Error;
pub use limits::{Gate, TenantLimits, Tenants};
pub use query::{Param, QuerySchema};
pub use schema::{Data, Field, Problem, Type, parse_json};
pub use text_rule::TextRule;

/// A single value: a query argument, a table cell or a JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// Always finite.
    Float(f64),
    Text(Box<str>),
}
