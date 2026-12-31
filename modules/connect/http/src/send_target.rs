//! Resolve paths without allowing an app-supplied path to pick the origin.

use std::net::IpAddr;

use http::Uri;
use v2_sdk::Error;

const MAX_URL: usize = 2048;

pub(crate) fn check_base(base: &str) -> Result<(), Error> {
    let uri = absolute(base)?;
    if uri.query().is_some() {
        return Err(invalid("the HTTP base address must not contain a query"));
    }
    Ok(())
}

pub(super) fn initial(base: &str, path: &str) -> Result<Uri, Error> {
    // Separate size checks bound the allocation before assembling the URL.
    if path.len() > MAX_URL || !path.starts_with('/') || path.starts_with("//") {
        return Err(invalid("the HTTP path must start with one slash"));
    }
    if dotted(path.split('?').next().unwrap_or("")) {
        return Err(invalid("the HTTP path must not contain . or .. as a part"));
    }
    let uri = absolute(base)?;
    if uri.query().is_some() {
        return Err(invalid("the HTTP base address must not contain a query"));
    }
    let path = format!("{}{}", uri.path().trim_end_matches('/'), path);
    joined(&uri, &path)
}

pub(super) fn redirect(from: &Uri, location: &str) -> Result<Uri, Error> {
    if location.len() > MAX_URL || location.contains('\\') {
        return Err(invalid("the redirect address is not valid"));
    }
    // URI fragments belong to the client and never go on the network.
    let location = location.split_once('#').map_or(location, |(path, _)| path);
    if location.is_empty() {
        return Ok(from.clone());
    }
    if location.starts_with("//") {
        return absolute(&format!("{}:{location}", from.scheme_str().unwrap_or("")));
    }
    // A colon in the first path component denotes a scheme. Do not treat an
    // unsupported scheme as a path under the current host.
    let first = location.split(['/', '?']).next().unwrap_or("");
    if first.contains(':') {
        return absolute(location);
    }
    if location.starts_with('?') {
        return joined(from, &format!("{}{location}", from.path()));
    }
    let path = if location.starts_with('/') {
        location.to_owned()
    } else {
        let folder = from.path().rsplit_once('/').map_or("", |(folder, _)| folder);
        format!("{folder}/{location}")
    };
    let (path, query) = path.split_once('?').map_or((path.as_str(), None), |(path, query)| (path, Some(query)));
    let mut path = without_dots(path);
    if let Some(query) = query {
        path.push('?');
        path.push_str(query);
    }
    joined(from, &path)
}

pub(super) fn same_origin(a: &Uri, b: &Uri) -> bool {
    a.scheme() == b.scheme()
        && a.host().zip(b.host()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        && port(a) == port(b)
}

pub(super) fn host_matches(uri: &Uri, host: &str) -> bool {
    // Match the name in the URI, never its CNAME, a DNS suffix or a wildcard.
    uri.host().is_some_and(|name| bare(name).eq_ignore_ascii_case(bare(host)))
}

fn bare(host: &str) -> &str {
    host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host)
}

fn port(uri: &Uri) -> u16 {
    uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 })
}

fn joined(base: &Uri, path: &str) -> Result<Uri, Error> {
    let scheme = base.scheme_str().ok_or_else(|| invalid("the HTTP address needs a scheme"))?;
    let authority = base.authority().ok_or_else(|| invalid("the HTTP address needs a host"))?;
    absolute(&format!("{scheme}://{authority}{path}"))
}

fn absolute(url: &str) -> Result<Uri, Error> {
    if url.len() > MAX_URL || url.contains(['#', '\\']) {
        return Err(invalid("the HTTP address is not valid or is too long"));
    }
    let uri: Uri = url.parse().map_err(|_| invalid("the HTTP address is not valid"))?;
    if !matches!(uri.scheme_str(), Some("https" | "http")) {
        return Err(invalid("the HTTP address must use HTTPS or HTTP"));
    }
    let authority = uri.authority().ok_or_else(|| invalid("the HTTP address needs a host"))?;
    if authority.as_str().contains('@') {
        return Err(invalid("the HTTP address must not contain credentials"));
    }
    let host = uri.host().filter(|host| !host.is_empty()).ok_or_else(|| invalid("the HTTP address needs a host"))?;
    let explicit_port = match authority.as_str().strip_prefix('[') {
        Some(ipv6) => ipv6.split_once(']').is_some_and(|(_, suffix)| !suffix.is_empty()),
        None => authority.as_str().contains(':'),
    };
    if explicit_port && uri.port_u16().is_none_or(|port| port == 0) {
        return Err(invalid("the HTTP port is not valid"));
    }
    if uri.scheme_str() == Some("http")
        && !host.eq_ignore_ascii_case("localhost")
        && !bare(host).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    {
        return Err(invalid("plain HTTP is allowed only to a loopback address"));
    }
    Ok(uri)
}

/// Whether a part of the path is `.` or `..`, also written with `%2e`: a value of
/// a user in the path could else leave the folder of the base address. A server
/// may read `%2f`, `%5c` and `\` as `/` too, so they part it here as well.
fn dotted(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace("%2e", ".").replace("%2f", "/").replace("%5c", "/");
    path.split(['/', '\\']).any(|part| part == "." || part == "..")
}

fn without_dots(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/').skip(1) {
        match part {
            "." => {}
            ".." => { parts.pop(); }
            _ => parts.push(part),
        }
    }
    if path.ends_with("/.") || path.ends_with("/..") {
        parts.push("");
    }
    format!("/{}", parts.join("/"))
}

fn invalid(message: &'static str) -> Error {
    Error::refused("E_UNAVAILABLE", message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_cannot_leave_the_folder_of_the_base() {
        let base = "https://api.example.org/v1";
        for path in ["/../admin", "/a/../../b", "/.", "/%2e%2e/admin", "/.%2E/admin", "/a/%2E", "//evil.example", "x", "/..%2fadmin",
            "/a%2F..", "/%2e%2e%2Fadmin", "/..%5cadmin", "/a\\..\\b"]
        {
            assert!(initial(base, path).is_err(), "{path}");
        }
        for path in ["/a.b", "/...", "/a?x=../y", "/%2ehidden", "/a%2Fb", "/a%2F..b"] {
            assert!(initial(base, path).is_ok_and(|uri| uri.path().starts_with("/v1/")), "{path}");
        }
    }
}
