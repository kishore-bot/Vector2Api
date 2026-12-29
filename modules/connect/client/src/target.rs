//! A URL, checked: HTTPS, or plain HTTP only to a loopback address. No user name
//! and no password in the URL, because a secret in a URL reaches logs.

use std::net::IpAddr;

use crate::error::{Error, Kind};

/// The longest URL the client takes.
const MAX_URL: usize = 2048;

/// One checked URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) https: bool,
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Path and query, as sent on the request line.
    pub(crate) path: String,
}

impl Target {
    pub(crate) fn parse(url: &str) -> Result<Self, Error> {
        if url.len() > MAX_URL {
            return Err(Error::new(Kind::Refused, "the URL is too long"));
        }
        let uri: http::Uri = url.parse().map_err(|_| Error::new(Kind::Refused, "the URL is not valid"))?;
        let https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            _ => return Err(Error::new(Kind::Refused, "use an https URL, or http only to a loopback address")),
        };
        let authority = uri.authority().ok_or(Error::new(Kind::Refused, "the URL needs a host"))?;
        if authority.as_str().contains('@') {
            return Err(Error::new(Kind::Refused, "the URL must not carry a user name or a password"));
        }
        // An IPv6 literal comes with its brackets; the rest of the client wants the bare address.
        let host = uri
            .host()
            .ok_or(Error::new(Kind::Refused, "the URL needs a host"))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if host.is_empty() {
            return Err(Error::new(Kind::Refused, "the URL needs a host"));
        }
        if !https && !is_loopback_name(&host) {
            return Err(Error::new(Kind::Refused, "plain HTTP is allowed only to a loopback address"));
        }
        let port = uri.port_u16().unwrap_or(if https { 443 } else { 80 });
        if port == 0 {
            return Err(Error::new(Kind::Refused, "the URL port is not valid"));
        }
        let path = uri.path_and_query().map_or("/", |value| value.as_str()).to_owned();
        Ok(Self { https, host, port, path })
    }

    /// Host and port as they go to the server. The usual port is left out: signed
    /// requests (S3) and virtual hosts compare this text.
    pub(crate) fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let usual = if self.https { 443 } else { 80 };
        if self.port == usual { host } else { format!("{host}:{}", self.port) }
    }

    /// Scheme, host and port: the start of the URL of an HTTP/2 request.
    pub(crate) fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}", self.authority())
    }
}

/// `localhost` or a loopback IP address.
pub(crate) fn is_loopback_name(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
