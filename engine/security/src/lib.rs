//! Who sends a request and what it may do: tokens, permissions, trusted
//! proxies, rates and the headers of every answer.

mod access;
mod adaptive;
mod auth;
pub mod edge;
mod origin;
mod proxies;
mod rate;

pub use access::{Access, AccessTable, Roles};
pub use adaptive::{Adaptive, AdaptiveLimit, AdaptivePermit, LatencySample};
pub use auth::{
    Authenticator, Caller, CookieLogin, Identity, IdentityAuthenticator, MAX_PERMISSIONS,
    StaticTokens, bearer_token, valid_permission,
};
pub use origin::{one_header, origin_allowed};
pub use proxies::{Network, Proxies};
pub use rate::*;
