//! `Request`: what a `@raw` route gets. The headers that hold a login or a proof
//! of one are not in it: the engine has checked them, and `caller: Caller` says
//! who it is.

use percent_encoding::percent_decode_str;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyTuple};
use v2_runtime::RawRequest;

use super::out::Rules;

/// Never shown: the engine reads them itself.
const HIDDEN: [&str; 3] = ["authorization", "proxy-authorization", "dpop"];

/// The request of a `@raw` route.
#[pyclass(frozen, module = "vector2", name = "Request")]
pub(crate) struct RawIn {
    #[pyo3(get)]
    method: String,
    #[pyo3(get)]
    path: String,
    /// As it was sent, without the `?`.
    #[pyo3(get)]
    query: String,
    /// Names in lower case, in the order they came.
    headers: Vec<(String, String)>,
    /// The cookies without those of the login.
    cookies: Vec<(String, String)>,
    #[pyo3(get)]
    body: Py<PyBytes>,
    /// Names of the cookies of the login, to say why one is not there.
    login: Vec<String>,
    /// Those of `CookieSession`.
    sealed: Vec<String>,
}

/// Each byte as a character (ISO 8859-1), so no header is lost.
fn text(value: &[u8]) -> String {
    value.iter().map(|&byte| char::from(byte)).collect()
}

/// The pairs of the `Cookie` headers that are not of the login. HTTP/2 sends
/// each cookie in a header of its own, so all of them are read.
fn cookies_of<'a>(headers: impl Iterator<Item = &'a [u8]>, rules: &Rules) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for header in headers {
        for pair in text(header).split(';') {
            // What is no pair is left out: it could hide a token.
            let Some((name, value)) = pair.split_once('=') else { continue };
            let (name, value) = (name.trim(), value.trim());
            if !name.is_empty() && !rules.login_cookie(name) && !rules.sealed_cookie(name) {
                found.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    found
}

pub(super) fn build<'py>(py: Python<'py>, raw: &RawRequest, rules: &Rules) -> PyResult<Bound<'py, PyAny>> {
    let cookies = cookies_of(raw.headers.get_all(http::header::COOKIE).iter().map(|one| one.as_bytes()), rules);
    let mut headers = Vec::with_capacity(raw.headers.len());
    for (name, value) in &raw.headers {
        let name = name.as_str();
        if !HIDDEN.contains(&name) && name != "cookie" {
            headers.push((name.to_owned(), text(value.as_bytes())));
        }
    }
    let shown: Vec<String> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
    if !shown.is_empty() {
        headers.push(("cookie".to_owned(), shown.join("; ")));
    }
    let request = RawIn {
        method: raw.method.as_str().to_owned(),
        path: raw.path.to_string(),
        query: raw.query.to_string(),
        headers,
        cookies,
        body: PyBytes::new(py, &raw.body).unbind(),
        login: rules.login_names(),
        sealed: rules.session_names.clone(),
    };
    Ok(Bound::new(py, request)?.into_any())
}

fn decoded(text: &str) -> String {
    percent_decode_str(&text.replace('+', " ")).decode_utf8_lossy().into_owned()
}

#[pymethods]
impl RawIn {
    /// Every header as `Header(name, value)`.
    #[getter]
    fn headers<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        let class = py.import("vector2.answer")?.getattr("Header")?;
        let made = self.headers.iter().map(|(name, value)| class.call1((name, value)));
        PyTuple::new(py, made.collect::<PyResult<Vec<_>>>()?)
    }

    /// The first header of this name, or None.
    fn header(&self, name: &str) -> PyResult<Option<&str>> {
        let name = name.to_ascii_lowercase();
        if HIDDEN.contains(&name.as_str()) {
            return Err(PyRuntimeError::new_err(format!(
                "a Request does not show {name}: the engine checks the login itself. Take `caller: Caller`."
            )));
        }
        Ok(self.headers.iter().find(|(one, _)| *one == name).map(|(_, value)| value.as_str()))
    }

    /// The value of every header of this name.
    fn header_all(&self, name: &str) -> PyResult<Vec<&str>> {
        self.header(name)?;
        let name = name.to_ascii_lowercase();
        Ok(self.headers.iter().filter(|(one, _)| *one == name).map(|(_, value)| value.as_str()).collect())
    }

    /// The first cookie of this name, as it was sent, or None.
    fn cookie(&self, name: &str) -> PyResult<Option<&str>> {
        if self.login.iter().any(|one| one.eq_ignore_ascii_case(name)) {
            return Err(PyRuntimeError::new_err(format!(
                "a Request does not show the cookie {name}: it holds the login. Take `caller: Caller`."
            )));
        }
        if self.sealed.iter().any(|one| one.eq_ignore_ascii_case(name)) {
            return Err(PyRuntimeError::new_err(format!(
                "a Request does not show the cookie {name}: it is sealed. Take `CookieSession[TheClass]`."
            )));
        }
        Ok(self.cookies.iter().find(|(one, _)| one == name).map(|(_, value)| value.as_str()))
    }

    /// The pairs of the query, decoded, in order.
    fn query_pairs(&self) -> Vec<(String, String)> {
        let pairs = self.query.split('&').filter(|pair| !pair.is_empty());
        pairs
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (decoded(name), decoded(value))
            })
            .collect()
    }

    /// The first value of `name` in the query, decoded, or None.
    fn query_value(&self, name: &str) -> Option<String> {
        self.query_pairs().into_iter().find(|(one, _)| one == name).map(|(_, value)| value)
    }

    // Neither the body nor a value: they may be secrets.
    fn __repr__(&self) -> String {
        format!("Request({} {})", self.method, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cookie_of_the_login_is_shown() {
        let rules = Rules { session_cookie: Some("sid".into()), login_cookie: Some("my-login".into()), ..Rules::default() };
        let headers: [&[u8]; 3] = [b"a=1; __Host-access=x; SID =y", b"MY-LOGIN=z; lonely; b = 2 ", b"__host-refresh=r"];
        let found = cookies_of(headers.into_iter(), &rules);
        let wanted = [("a", "1"), ("b", "2")].map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(found, wanted);
    }
}
