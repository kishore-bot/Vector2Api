//! The one way to a Redis or Valkey server: how a client is made (address, TLS,
//! login), the `[cache]` settings, and a connection that never holds a request
//! for long. The broker module, the cache and the request limits use it.

mod link;
mod settings;

use std::path::Path;

pub use link::{Link, Log};
pub use redis;
pub use settings::Settings;

/// Who to log in as. A server with `requirepass` has a password and no user.
pub struct Login<'a> {
    pub user: Option<&'a str>,
    pub password: Option<&'a str>,
}

/// A client of one server. Nothing is connected yet. None when the certificate
/// file cannot be read or the parts do not make an address.
#[must_use]
pub fn client(host: &str, port: u16, tls: bool, login: &Login<'_>, ca_file: Option<&Path>) -> Option<redis::Client> {
    use redis::{ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};
    // Two providers in one process would make rustls refuse to choose.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let address = if tls {
        ConnectionAddr::TcpTls { host, port, insecure: false, tls_params: None }
    } else {
        ConnectionAddr::Tcp(host, port)
    };
    let mut info = RedisConnectionInfo::default();
    if let Some(user) = login.user {
        info = info.set_username(user);
    }
    if let Some(password) = login.password {
        info = info.set_password(password);
    }
    let info = address.into_connection_info().ok()?.set_redis_settings(info);
    match ca_file {
        Some(path) if tls => {
            let root_cert = Some(std::fs::read(path).ok()?);
            redis::Client::build_with_tls(info, TlsCertificates { client_tls: None, root_cert }).ok()
        }
        _ => redis::Client::open(info).ok(),
    }
}
