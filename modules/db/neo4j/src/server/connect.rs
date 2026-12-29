//! The Bolt client of one entry. It opens no connection here: the first use does.

use std::time::Duration;

use neo4rs::{ConfigBuilder, Graph};

use crate::server::settings::{Settings, Tls};

/// How long a new connection may take: TCP, TLS and the login.
const CONNECT: Duration = Duration::from_secs(10);

/// Rows that one trip of a result brings.
const FETCH: usize = 1000;

/// A pool of at most `size` connections. `response` is the longest wait for one
/// answer of the server.
///
/// # Errors
/// The client refuses the settings.
pub(crate) fn graph(settings: &Settings, size: u32, response: Duration) -> Result<Graph, String> {
    // The client uses the provider of the process. Another module may have set it.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // `bolt+s` checks the certificate and the name of the server.
    let scheme = if settings.tls == Tls::Off { "bolt" } else { "bolt+s" };
    let host = &settings.host;
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
    let password = settings.password.as_ref().map_or("", |secret| secret.expose());
    let mut config = ConfigBuilder::default()
        .uri(format!("{scheme}://{host}:{}", settings.port))
        .user(settings.user.as_str())
        .password(password)
        .db(settings.database.as_str())
        .max_connections(usize::try_from(size).unwrap_or(usize::MAX))
        .fetch_size(FETCH)
        .connection_timeout(CONNECT)
        .acquire_timeout(settings.wait)
        .response_timeout(response);
    if let Tls::Ca(path) = &settings.tls {
        config = config.with_client_certificate(path);
    }
    // The error of the client may name the address, never the password.
    let config = config.build().map_err(|error| format!("Neo4j settings are not accepted: {error}"))?;
    Graph::connect(config).map_err(|error| format!("Neo4j settings are not accepted: {error}"))
}
