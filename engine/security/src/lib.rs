//! Who sends a request and what it may do: tokens, permissions, trusted
//! proxies, rates, browser origins (CORS) and the headers of every answer.

mod access;
mod adaptive;
mod auth;
mod cache;
mod cookies;
mod cors;
pub mod edge;
mod identity;
mod origin;
mod proxies;
mod rate;
pub mod seal;
mod set_cookie;
mod vary;
mod writes;

pub use access::{Access, AccessTable, Roles, names};
pub use adaptive::{Adaptive, AdaptiveLimit, AdaptivePermit, BodyArrival, LatencySample};
pub use auth::{Authenticator, Caller, StaticTokens, bearer_token, dpop_token};
pub use cache::{KEEP, TokenCache, TokenKey, token_key};
pub use cookies::{CookieLogin, guarded_name};
pub use v2_core::cookies::{Twice, cookie_value, has_cookie};
pub use cors::{Cors, CorsRules, Preflight, is_preflight};
pub use identity::{
    Binding, Identity, IdentityAuthenticator, MAX_NAME, MAX_PERMISSIONS, Refusal, Verified,
    valid_permission,
};
pub use origin::{Origins, one_header, origin_allowed};
pub use proxies::{Network, Proxies};
pub use rate::*;
pub use set_cookie::check_set_cookie;
pub use vary::add_vary;
pub use writes::WriteRule;
