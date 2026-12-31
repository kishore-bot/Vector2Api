//! The request of `vector2 call`: the address, the sending and the answer.

use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use http::Uri;
use v2_dpop::ClientKey;
use v2_runtime::WAY;
use v2_studio_format::{Call as Answer, FORMAT, Header, Step};

use super::dpop;

/// How long the whole request may take, without `--wait`.
const LIMIT: u32 = 60;
/// The most bytes that are read of an answer, and that are shown of it.
const MOST_READ: usize = 8 << 20;
const MOST_SHOWN: usize = 1 << 20;

pub(super) struct Request {
    pub method: String,
    /// With its query.
    pub path: String,
    /// None: the body is JSON.
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    pub token: Option<String>,
    pub ca: PathBuf,
    /// Set: the request carries a DPoP proof of this key.
    pub key: Option<ClientKey>,
    /// Those of `--header` and `--cookie`.
    pub headers: Vec<(String, String)>,
    /// `--wait`, in seconds.
    pub wait: Option<u32>,
}

fn encoded(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let plain = byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || keep_slash && byte == b'/';
        match plain {
            true => out.push(char::from(byte)),
            false => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The method and path of the handler `name`, with `values` put into the path
/// and, what is left, into the query. `routes` are `(method, path, handler)`.
pub(super) fn fill(
    routes: &[(String, String, String)],
    name: &str,
    values: &[(String, String)],
) -> Result<(String, String), String> {
    let found: Vec<_> = routes
        .iter()
        .filter(|(_, _, handler)| name == handler || name.ends_with(&format!(".{handler}")))
        .collect();
    let (method, pattern) = match found.as_slice() {
        [(method, path, _)] => (method.clone(), path.as_str()),
        [] => {
            let mut known: Vec<&str> = routes.iter().map(|route| route.2.as_str()).collect();
            known.sort_unstable();
            return Err(format!("the app has no route of {name}. It has: {}", known.join(", ")));
        }
        more => {
            let listed: Vec<String> = more.iter().map(|(method, path, _)| format!("{method} {path}")).collect();
            return Err(format!(
                "{name} has several routes. Name one: vector2 call {}",
                listed.join(" | ")
            ));
        }
    };
    let mut left: Vec<&(String, String)> = values.iter().collect();
    let mut path = String::new();
    for (at, part) in pattern.split('/').enumerate() {
        if at > 0 {
            path.push('/');
        }
        let Some(inner) = part.strip_prefix('{').and_then(|part| part.strip_suffix('}')) else {
            path.push_str(part);
            continue;
        };
        let (key, rest) = match inner.split_once(':') {
            Some((key, kind)) => (key, kind == "*"),
            None => (inner, false),
        };
        let Some(found) = left.iter().position(|(name, _)| name == key) else {
            return Err(format!("{pattern} needs {key}. Write {key}=VALUE"));
        };
        path.push_str(&encoded(&left.remove(found).1, rest));
    }
    for (at, (key, value)) in left.into_iter().enumerate() {
        path.push(if at == 0 { '?' } else { '&' });
        path.push_str(&encoded(key, false));
        path.push('=');
        path.push_str(&encoded(value, false));
    }
    Ok((method, path))
}

/// The address, which must be of this computer: a dev token goes nowhere else,
/// and `--flavor dev` says nothing about a server somewhere else.
fn address(url: &str, path: &str) -> Result<Uri, String> {
    let base = url.trim_end_matches('/');
    let uri: Uri = format!("{base}{path}").parse().map_err(|_| format!("{url}{path} is no address"))?;
    if uri.scheme_str() != Some("https") {
        return Err("--url must start with https://, such as https://localhost:8443".into());
    }
    let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
    let here = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !here {
        return Err(format!(
            "vector2 call sends only to this computer (localhost, 127.0.0.1 or ::1), not to {host}"
        ));
    }
    Ok(uri)
}

fn build(url: &str, request: &Request, nonce: Option<&str>) -> Result<http::Request<Bytes>, String> {
    let uri = address(url, &request.path)?;
    let mut builder = http::Request::builder().method(request.method.as_str()).uri(uri.clone()).header(WAY, "1");
    if let Some(key) = &request.key {
        let token = request.token.as_deref();
        let proof = dpop::proof(key, &request.method, &uri.to_string(), token, nonce)?;
        builder = builder.header("dpop", proof);
    }
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    // `--header Content-Type` says it itself, as for a `@raw` route.
    let said = request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    if !request.body.is_empty() && !said {
        builder = builder.header(CONTENT_TYPE, request.content_type.as_deref().unwrap_or("application/json"));
    }
    if let Some(token) = &request.token {
        // The error must not hold the token.
        let scheme = if request.key.is_some() { "DPoP" } else { "Bearer" };
        let mut value = HeaderValue::from_str(&format!("{scheme} {token}"))
            .map_err(|_| "VECTOR_TOKEN has a character that no header can hold".to_owned())?;
        value.set_sensitive(true);
        builder = builder.header(AUTHORIZATION, value);
    }
    builder
        .body(Bytes::from(request.body.clone()))
        .map_err(|error| format!("the request cannot be made: {error}"))
}

/// The text of an answer, without the token, cut at a whole character.
fn shown(bytes: &[u8], token: Option<&str>) -> (String, bool) {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if let Some(token) = token {
        text = text.replace(token, "***");
    }
    let cut = text.len() > MOST_SHOWN;
    if cut {
        let mut end = MOST_SHOWN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    (text, cut)
}

/// Sends and reads the whole answer. A status of any kind is an answer.
pub(super) fn send(url: &str, request: &Request) -> Result<Answer, String> {
    let ca = request.ca.as_path();
    if !ca.is_file() {
        return Err(format!(
            "there is no certificate at {}. Start the app once with vector2 dev",
            ca.display()
        ));
    }
    let made = build(url, request, None)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let seconds = request.wait.unwrap_or(LIMIT);
    let limit = Duration::from_secs(seconds.into());
    let start = Instant::now();
    let exchange = |made| {
        runtime
            .block_on(v2_transport::call_bounded(made, Some(ca), limit, MOST_READ))
            .map_err(|error| match error.kind() {
                ErrorKind::TimedOut => format!(
                    "no whole answer within {} s. Is the server running at {url}? A stream that \
                     never ends cannot be read by call",
                    seconds
                ),
                _ => format!("no answer: {error}"),
            })
    };
    let mut response = exchange(made)?;
    // A server that asks for its nonce gets the same request once more (RFC 9449, 8).
    let refused = matches!(response.status().as_u16(), 400 | 401);
    if request.key.is_some()
        && refused
        && let Some(nonce) = response.headers().get("dpop-nonce").and_then(|value| value.to_str().ok())
    {
        response = exchange(build(url, request, Some(nonce))?)?;
    }
    let time_ms = start.elapsed().as_secs_f64() * 1000.0;
    let token = request.token.as_deref();
    // The app never put it there: it is told apart from the answer.
    let way = response.headers().get(WAY).and_then(|way| serde_json::from_slice::<Vec<Step>>(way.as_bytes()).ok());
    let way = way.unwrap_or_default().into_iter();
    let way = way.map(|step| Step { said: shown(step.said.as_bytes(), token).0, ..step }).collect();
    let headers = response.headers().iter().filter(|(name, _)| **name != WAY).map(|(name, value)| Header {
        name: name.as_str().to_owned(),
        value: shown(value.as_bytes(), token).0,
    });
    let headers = headers.collect();
    let (body, cut) = shown(response.body(), token);
    Ok(Answer {
        format: FORMAT,
        error: None,
        status: response.status().as_u16(),
        time_ms,
        headers,
        body,
        cut,
        way,
    })
}

#[cfg(test)]
mod tests {
    use super::{address, fill};

    #[test]
    fn a_name_fills_its_path_and_query() {
        let routes = [("GET".to_owned(), "/orders/{id}".to_owned(), "Orders.get".to_owned())];
        let values = [("id".to_owned(), "a b".to_owned()), ("full".to_owned(), "1".to_owned())];
        let (method, path) = fill(&routes, "shop.Orders.get", &values).expect("found");
        assert_eq!((method.as_str(), path.as_str()), ("GET", "/orders/a%20b?full=1"));
        assert!(fill(&routes, "Orders.get", &[]).is_err());
        assert!(fill(&routes, "Orders.put", &values).is_err());
    }

    #[test]
    fn only_this_computer_is_an_address() {
        assert!(address("https://localhost:8443", "/a").is_ok());
        assert!(address("https://[::1]:1", "/a").is_ok());
        assert!(address("http://localhost:8443", "/a").is_err());
        assert!(address("https://example.com", "/a").is_err());
        assert!(address("https://localhost@example.com", "/a").is_err());
    }
}
