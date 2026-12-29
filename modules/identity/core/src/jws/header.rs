//! The protected header of a token.

use serde_json::Value;

use crate::alg::Alg;
use crate::json;

/// Header names that would let a token bring or point to its own key, and `crit`,
/// of which this code understands no entry.
const REFUSED: [&str; 5] = ["crit", "jku", "jwk", "x5u", "x5c"];
/// The accepted values of `typ` (RFC 8725 and RFC 9068).
const TYPES: [&str; 3] = ["JWT", "at+jwt", "application/at+jwt"];
const MAX_KID: usize = 256;

/// `alg` and `kid` of an accepted header.
pub(super) fn read(bytes: &[u8]) -> Option<(Alg, Option<String>)> {
    let header = json::object(bytes)?;
    if REFUSED.iter().any(|name| header.contains_key(*name)) {
        return None;
    }
    if header.get("b64").is_some_and(|value| value.as_bool() != Some(true)) {
        return None;
    }
    let typ_ok = header.get("typ").is_none_or(|typ| {
        typ.as_str().is_some_and(|typ| TYPES.iter().any(|known| known.eq_ignore_ascii_case(typ)))
    });
    if !typ_ok {
        return None;
    }
    let alg = Alg::from_name(header.get("alg")?.as_str()?)?;
    let kid = match header.get("kid") {
        None => None,
        Some(Value::String(kid)) if plain_kid(kid) => Some(kid.clone()),
        Some(_) => return None,
    };
    Some((alg, kid))
}

/// A key id is a short plain text.
pub(crate) fn plain_kid(kid: &str) -> bool {
    !kid.is_empty() && kid.len() <= MAX_KID && !kid.chars().any(char::is_control)
}
