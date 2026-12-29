//! The answers of the web paths and the two cookies. Every cookie is `__Host-`,
//! `Secure`, `HttpOnly`, `Path=/`, `SameSite=Lax` (Strict would not come back from
//! the provider).

use serde_json::json;
use v2_sdk::{Reply, Val};

pub(crate) const PENDING_COOKIE: &str = "__Host-oidc";
pub(crate) const SESSION_COOKIE: &str = "__Host-access";

/// A `set-cookie` value. `seconds` 0 removes the cookie.
pub(crate) fn cookie(name: &str, value: &str, seconds: u64) -> String {
    format!("{name}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={seconds}")
}

fn reply(status: i64, headers: Vec<(&str, String)>, body: Option<Vec<u8>>) -> Reply {
    let common = [("cache-control", "no-store".to_owned()), ("referrer-policy", "no-referrer".to_owned())];
    let headers = common
        .into_iter()
        .chain(headers)
        .map(|(name, value)| Val::list([Val::from(name), Val::from(value)]));
    Reply::Value(Val::list([Val::from(status), Val::list(headers), body.map_or(Val::Null, Val::from)]))
}

/// 303 to `location`, with cookies.
pub(crate) fn redirect(location: String, cookies: impl IntoIterator<Item = String>) -> Reply {
    let mut headers = vec![("location", location)];
    headers.extend(cookies.into_iter().map(|value| ("set-cookie", value)));
    reply(303, headers, None)
}

/// A refusal in the error form of the engine.
pub(crate) fn refusal(status: i64, code: &str, message: &str, cookies: impl IntoIterator<Item = String>) -> Reply {
    let mut headers = vec![("content-type", "application/json".to_owned())];
    headers.extend(cookies.into_iter().map(|value| ("set-cookie", value)));
    let body = json!({"error": {"code": code, "message": message}});
    reply(status, headers, Some(body.to_string().into_bytes()))
}

/// 204 with cookies.
pub(crate) fn done(cookies: impl IntoIterator<Item = String>) -> Reply {
    reply(204, cookies.into_iter().map(|value| ("set-cookie", value)).collect(), None)
}

pub(crate) fn too_many() -> Reply {
    refusal(429, "E_RATE_LIMIT", "Too many logins from this address. Try again in a minute.", [])
}

pub(crate) fn not_set_up() -> Reply {
    refusal(404, "E_NOT_FOUND", "There is no login here.", [])
}

pub(crate) fn unavailable() -> Reply {
    refusal(503, "E_UNAVAILABLE", "The login provider cannot be reached now. Try again.", [])
}
