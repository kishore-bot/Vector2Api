//! The classes of `CookieSession` of all routes: how many there may be, how
//! long each cookie may be, and the key that seals them.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_config::{Config, LimitSettings};

use crate::declare::{CookieKeys, CookieShape, Operation};
use crate::errors::{from_core, stop};
use super::super::make::Maker;

/// The most classes of an app: all of them travel with every request.
const MOST_CLASSES: usize = 4;
/// What a browser keeps of one cookie.
const BROWSER: u64 = 4096;
/// Less than this holds hardly a value.
const LEAST: usize = 256;

/// The names of the session cookies. `[session]` is read only when there is one.
pub(super) fn read(
    config: &mut Config,
    compiled: &[(Arc<Operation>, Arc<[Maker]>)],
    limits: &LimitSettings,
    // `[security] session_cookie` and the cookie of the auth module.
    logins: [Option<&str>; 2],
) -> PyResult<Vec<String>> {
    let mut shapes: Vec<&Arc<CookieShape>> = Vec::new();
    for shape in compiled.iter().flat_map(|(operation, _)| operation.cookies()) {
        if !shapes.iter().any(|one| Arc::ptr_eq(one, shape)) {
            shapes.push(shape);
        }
    }
    if shapes.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = shapes.iter().map(|one| one.name.clone()).collect();
    if shapes.len() > MOST_CLASSES {
        stop!(
            "an app has at most {MOST_CLASSES} classes of CookieSession, because a browser sends all of them \
             with every request. Put values of {} together.",
            names.join(", ")
        );
    }
    if let Some(name) = names.iter().find(|name| logins.iter().flatten().any(|one| one.eq_ignore_ascii_case(name))) {
        stop!("{name} is the cookie of the login and of a CookieSession. Give one of them another name.");
    }
    let settings = config.session_cookies().map_err(from_core)?;
    // All of them together take at most half of the headers of a request: a browser
    // that sends more is refused, also on the request that would remove them.
    let share = (limits.max_header_bytes / 2 / shapes.len() as u64).min(BROWSER);
    let most = usize::try_from(share).unwrap_or(LEAST);
    if most < LEAST {
        stop!(
            "[limits] max_header_bytes leaves {most} bytes for each session cookie, which is too little. \
             Raise it, or use fewer classes of CookieSession."
        );
    }
    let keys = Arc::new(CookieKeys { settings, most });
    for shape in shapes {
        // A class of one app: set once.
        let _ = shape.keys.set(keys.clone());
    }
    Ok(names)
}
