//! The rule for a `set-cookie` that a module answers: only guarded names, and only
//! with the attributes that keep the cookie from scripts, from plain HTTP and
//! from other websites.

use crate::cookies::guarded_name;

/// Why a `set-cookie` of a module is refused. The words name no value.
pub fn check_set_cookie(value: &str) -> Result<(), &'static str> {
    let mut parts = value.split(';');
    let pair = parts.next().unwrap_or_default();
    let Some((name, _)) = pair.split_once('=') else {
        return Err("a set-cookie without name=value");
    };
    if !guarded_name(name) {
        return Err("a set-cookie whose name does not start with __Host- or __Secure-");
    }
    // A browser takes the last of two attributes, so each one comes once.
    let (mut secure, mut http_only, mut path, mut site) = (false, false, false, false);
    let mut seen: Vec<String> = Vec::new();
    for part in parts {
        let (key, attribute) = match part.split_once('=') {
            Some((key, attribute)) => (key.trim(), Some(attribute.trim())),
            None => (part.trim(), None),
        };
        let key = key.to_ascii_lowercase();
        if seen.contains(&key) {
            return Err("a set-cookie with one attribute twice");
        }
        match (key.as_str(), attribute) {
            ("secure", None) => secure = true,
            ("httponly", None) => http_only = true,
            ("path", Some("/")) => path = true,
            ("path", _) => return Err("a set-cookie with a Path other than /"),
            ("samesite", Some(mode)) => {
                site = ["strict", "lax", "none"]
                    .iter()
                    .any(|known| mode.eq_ignore_ascii_case(known));
            }
            // Only digits: what stands behind a comma could be read as one more cookie.
            ("max-age", Some(age)) if !age.is_empty() && age.bytes().all(|byte| byte.is_ascii_digit()) => {}
            ("max-age", _) => return Err("a set-cookie whose Max-Age is not a whole number"),
            ("expires", Some(_)) | ("partitioned", None) => {}
            ("domain", Some(_)) if name.starts_with("__Secure-") => {}
            _ => return Err("a set-cookie with an attribute that is not allowed"),
        }
        seen.push(key);
    }
    if secure && http_only && path && site {
        return Ok(());
    }
    Err("a set-cookie without Secure, HttpOnly, Path=/ and SameSite")
}

#[cfg(test)]
mod tests {
    use super::check_set_cookie;

    const GOOD: &str = "__Host-refresh=abc; Secure; HttpOnly; Path=/; SameSite=Strict; Max-Age=60";

    #[test]
    fn a_cookie_needs_every_guard() {
        assert_eq!(check_set_cookie(GOOD), Ok(()));
        assert_eq!(
            check_set_cookie("__Secure-a=; path=/; secure; httponly; samesite=lax; domain=a.example"),
            Ok(())
        );
        for without in ["; Secure", "; HttpOnly", "; Path=/", "; SameSite=Strict"] {
            assert!(check_set_cookie(&GOOD.replace(without, "")).is_err(), "{without}");
        }
        for bad in [
            "refresh=abc; Secure; HttpOnly; Path=/; SameSite=Strict",
            " __Host-a=b; Secure; HttpOnly; Path=/; SameSite=Strict",
            "__Host-a",
        ] {
            assert!(check_set_cookie(bad).is_err(), "{bad}");
        }
        for added in ["; Path=/x", "; Domain=a.example", "; SameSite=Lax", "; Secure=no", ", x"] {
            assert!(check_set_cookie(&format!("{GOOD}{added}")).is_err(), "{added}");
        }
    }
}
