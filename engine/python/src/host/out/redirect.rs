//! Where a `Redirect` may send a client: a path of this server, or an origin
//! that `[answers] redirects` names. Anything else would let a stranger make a
//! link to this site that lands on theirs (an open redirect).

use http::{HeaderValue, StatusCode};
use pyo3::PyResult;
use pyo3::exceptions::PyValueError;

const MOST: usize = 2048;

pub(super) fn checked(to: &str, status: u16, origins: &[String]) -> PyResult<(StatusCode, HeaderValue)> {
    let status = match status {
        301 => StatusCode::MOVED_PERMANENTLY,
        302 => StatusCode::FOUND,
        303 => StatusCode::SEE_OTHER,
        307 => StatusCode::TEMPORARY_REDIRECT,
        308 => StatusCode::PERMANENT_REDIRECT,
        _ => return Err(PyValueError::new_err(format!("Redirect: status is 303, 307, 308, 301 or 302, not {status}"))),
    };
    if !allowed(to, origins) {
        let short: String = to.chars().take(100).collect();
        return Err(PyValueError::new_err(format!(
            "Redirect({short:?}) is refused. Give a path of the app, such as \"/tasks/7\", in plain ASCII \
             (percent encoded), or name the origin in [answers] redirects of vector.toml."
        )));
    }
    let location = HeaderValue::from_str(to).map_err(|_| PyValueError::new_err("Redirect: not an address"))?;
    Ok((status, location))
}

pub(super) fn allowed(to: &str, origins: &[String]) -> bool {
    // Browsers drop tabs and line breaks and read a backslash as a slash, so
    // only visible ASCII without one passes.
    if to.is_empty() || to.len() > MOST || !to.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return false;
    }
    if let Some(rest) = to.strip_prefix('/') {
        return !rest.starts_with('/');
    }
    let Some((scheme, rest)) = to.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let port = match scheme.to_ascii_lowercase().as_str() {
        "https" => ":443",
        "http" => ":80",
        _ => return false,
    };
    // A user name before `@` is a common trick: `https://shop.example@evil.example`.
    if authority.contains('@') {
        return false;
    }
    let origin = format!("{scheme}://{authority}").to_ascii_lowercase();
    let origin = origin.strip_suffix(port).unwrap_or(&origin);
    origins.iter().any(|one| one.strip_suffix(port).unwrap_or(one) == origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_of_the_app_and_named_origins_pass() {
        let named = ["https://pay.example.com".to_owned()];
        for good in [
            "/", "/tasks/7", "/a?next=//evil.example", "https://pay.example.com", "HTTPS://Pay.Example.com/x",
            "https://pay.example.com:443/x?y#z",
        ] {
            assert!(allowed(good, &named), "{good}");
        }
        for bad in [
            "", "tasks", "//evil.example", "/\\evil.example", "\\\\evil.example", "/\t/evil.example",
            "/\n/evil.example", " /a", "/a b", "/a\r\nSet-Cookie: x=1", "https://evil.example",
            "https://pay.example.com.evil.example", "https://pay.example.com@evil.example",
            "https://evil.example/https://pay.example.com", "https://pay.example.com:8443/x",
            "http://pay.example.com", "javascript:alert(1)", "data:text/html,x", "https:/pay.example.com",
            "/é",
        ] {
            assert!(!allowed(bad, &named), "{bad:?}");
        }
    }
}
