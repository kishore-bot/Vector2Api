//! Who sends a request and what it may do: tokens, permissions, trusted
//! proxies, rates, browser origins (CORS) and the headers of every answer.

mod access;
mod adaptive;
mod auth;
mod cors;
pub mod edge;
mod origin;
mod proxies;
mod rate;
mod vary;
mod writes;

pub use access::{Access, AccessTable, Roles};
pub use adaptive::{Adaptive, AdaptiveLimit, AdaptivePermit, LatencySample};
pub use auth::{
    Authenticator, Caller, CookieLogin, Identity, IdentityAuthenticator, MAX_PERMISSIONS,
    StaticTokens, bearer_token, valid_permission,
};
pub use cors::{Cors, CorsRules, Preflight, is_preflight};
pub use origin::{one_header, origin_allowed};
pub use proxies::{Network, Proxies};
pub use rate::*;
pub use vary::add_vary;
pub use writes::WriteRule;
