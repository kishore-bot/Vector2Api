//! The `Set-Cookie` line of a `SetCookie`. Every part is checked, so a value
//! that comes from a user cannot add an attribute or a second cookie.

use http::HeaderValue;
use pyo3::exceptions::PyValueError;
use pyo3::intern;
use pyo3::prelude::*;

use super::Rules;

const MOST_NAME: usize = 128;
const MOST_VALUE: usize = 4000;

pub(super) fn line(cookie: &Bound<'_, PyAny>, rules: &Rules) -> PyResult<HeaderValue> {
    let py = cookie.py();
    let name: String = cookie.getattr(intern!(py, "name"))?.extract()?;
    let value: String = cookie.getattr(intern!(py, "value"))?.extract()?;
    let max_age: Option<i64> = cookie.getattr(intern!(py, "max_age"))?.extract()?;
    let path: String = cookie.getattr(intern!(py, "path"))?.extract()?;
    let domain: Option<String> = cookie.getattr(intern!(py, "domain"))?.extract()?;
    let secure: bool = cookie.getattr(intern!(py, "secure"))?.extract()?;
    let http_only: bool = cookie.getattr(intern!(py, "http_only"))?.extract()?;
    let same_site: String = cookie.getattr(intern!(py, "same_site"))?.extract()?;
    written(&Parts { name, value, max_age, path, domain, secure, http_only, same_site }, rules)
        .map_err(PyValueError::new_err)
}

struct Parts {
    name: String,
    value: String,
    max_age: Option<i64>,
    path: String,
    domain: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: String,
}

fn written(cookie: &Parts, rules: &Rules) -> Result<HeaderValue, String> {
    let Parts { name, value, max_age, path, domain, secure, http_only, same_site } = cookie;
    let token = |b: u8| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&b);
    if name.is_empty() || name.len() > MOST_NAME || !name.bytes().all(token) {
        let short: String = name.chars().take(40).collect();
        return Err(format!("SetCookie: {short:?} is not the name of a cookie"));
    }
    if rules.login_cookie(name) {
        return Err(format!("SetCookie: {name} is the cookie of the login. Use another name."));
    }
    if rules.sealed_cookie(name) {
        return Err(format!("SetCookie: {name} is the cookie of a CookieSession. Write it with save and clear."));
    }
    // cookie-octet of RFC 6265: no space, quote, comma, semicolon or backslash.
    let octet = |b: u8| b.is_ascii_graphic() && !b"\",;\\".contains(&b);
    if value.len() > MOST_VALUE || !value.bytes().all(octet) {
        return Err(format!(
            "SetCookie: the value of {name} has a space, a quote, a comma, a semicolon, a backslash or \
             another byte that a cookie may not have. Encode it, such as base64.urlsafe_b64encode."
        ));
    }
    let attribute = |b: u8| (b' '..=b'~').contains(&b) && b != b';';
    if !path.starts_with('/') || path.len() > 1024 || !path.bytes().all(attribute) {
        return Err(format!("SetCookie: the path of {name} starts with / and has no semicolon"));
    }
    let host = |b: u8| b.is_ascii_alphanumeric() || b == b'.' || b == b'-';
    if domain.as_ref().is_some_and(|domain| domain.is_empty() || domain.len() > 253 || !domain.bytes().all(host)) {
        return Err(format!("SetCookie: the domain of {name} is a host name such as example.com"));
    }
    let same_site = match same_site.to_ascii_lowercase().as_str() {
        "lax" => "Lax",
        "strict" => "Strict",
        "none" if *secure => "None",
        "none" => return Err(format!("SetCookie: {name} with same_site=\"none\" needs secure=True")),
        _ => return Err(format!("SetCookie: same_site of {name} is \"lax\", \"strict\" or \"none\"")),
    };
    // A browser drops such a cookie when the rule of its prefix is broken.
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("__host-") && (!secure || path != "/" || domain.is_some()) {
        return Err(format!("SetCookie: {name} needs secure=True, path=\"/\" and no domain"));
    }
    if lower.starts_with("__secure-") && !secure {
        return Err(format!("SetCookie: {name} needs secure=True"));
    }
    let mut line = format!("{name}={value}; Path={path}");
    if let Some(age) = max_age {
        line.push_str(&format!("; Max-Age={}", age.max(&0)));
    }
    if let Some(domain) = domain {
        line.push_str(&format!("; Domain={domain}"));
    }
    if *secure {
        line.push_str("; Secure");
    }
    if *http_only {
        line.push_str("; HttpOnly");
    }
    line.push_str(&format!("; SameSite={same_site}"));
    HeaderValue::from_str(&line).map_err(|_| format!("SetCookie: {name} cannot be sent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(name: &str, value: &str) -> Parts {
        Parts {
            name: name.into(),
            value: value.into(),
            max_age: None,
            path: "/".into(),
            domain: None,
            secure: true,
            http_only: true,
            same_site: "lax".into(),
        }
    }

    #[test]
    fn a_cookie_is_safe_by_default_and_takes_no_injected_part() {
        let rules = Rules {
            session_cookie: Some("__Host-session".into()),
            login_cookie: Some("__Host-own".into()),
            session_names: vec!["__Host-s-cart".into()],
            ..Rules::default()
        };
        let line = written(&parts("theme", "dark"), &rules).unwrap();
        assert_eq!(line, "theme=dark; Path=/; Secure; HttpOnly; SameSite=Lax");
        for (name, value) in [
            ("a", "x; Domain=evil.example"), ("a", "x\r\nSet-Cookie: b=1"), ("a", "x y"), ("a", "x\0"),
            ("a;b", "x"), ("a=b", "x"), ("", "x"), ("__Host-access", "x"), ("__host-REFRESH", "x"),
            ("__Host-session", "x"), ("__Host-oidc", "x"), ("__Host-own", "x"), ("__host-S-Cart", "x"),
        ] {
            assert!(written(&parts(name, value), &rules).is_err(), "{name:?} {value:?}");
        }
        let mut loose = parts("__Host-x", "1");
        loose.secure = false;
        assert!(written(&loose, &rules).is_err());
        let mut inside = parts("a", "1");
        inside.path = "/; Domain=evil.example".into();
        assert!(written(&inside, &rules).is_err());
    }
}
