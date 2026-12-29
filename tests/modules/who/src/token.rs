//! What the fixtures answer for a token. A token is `KIND.USER`.

use std::time::{SystemTime, UNIX_EPOCH};

use v2_sdk::{Args, Error, Reply, Val};

/// `[token BYTES]` -> `[tenant, user, permissions, cap or NULL, until]`. The
/// tenant is the name of the module, so a test sees which one answered.
pub fn verify(module: &str, args: Args<'_>) -> Result<Reply, Error> {
    let token = match args.to_val() {
        Val::List(items) => match items.first() {
            Some(Val::Bytes(token)) => String::from_utf8(token.clone()).ok(),
            _ => None,
        },
        _ => None,
    };
    let unknown = || Error::refused("E_UNAUTHENTICATED", "no");
    let token = token.ok_or_else(unknown)?;
    let (kind, user) = token.split_once('.').ok_or_else(unknown)?;
    let mut tenant = module;
    let mut cap = Val::Null;
    let text = |names: &[&str]| Val::list(names.iter().map(|&name| Val::from(name)));
    match kind {
        _ if kind == module => {}
        // Every module knows these two.
        "both" => {}
        "key" => cap = text(&["read"]),
        // Only `who` cannot judge these.
        "down" | "maybe" if module == "who" => {
            return Err(Error::refused("E_UNAVAILABLE", "later"));
        }
        "maybe" => {}
        // A wrong answer.
        "empty" => tenant = "",
        _ => return Err(unknown()),
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    Ok(Reply::Value(Val::list([
        Val::from(tenant),
        Val::from(user),
        text(&["read", "write"]),
        cap,
        Val::from(i64::try_from(now + 60).unwrap_or(i64::MAX)),
    ])))
}
