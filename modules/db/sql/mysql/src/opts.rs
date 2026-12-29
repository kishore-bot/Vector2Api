//! The connection options of one entry: the server, TLS, the session settings
//! that every connection starts with, the pool limits and the statement cache.

use std::time::Duration;

use mysql_async::{Opts, OptsBuilder, PoolConstraints, PoolOpts, SslOpts};

use crate::settings::{Settings, Tls};

/// Prepared statements one connection keeps; the least used one is closed first.
pub const STATEMENTS: usize = 256;
/// A free connection stays this long at most (1.0.0 used the same).
const IDLE: Duration = Duration::from_secs(300);

/// Every connection runs these at once. The words are standard SQL, because
/// MariaDB before 11.1 has no `transaction_isolation` variable. 1.0.0 also set
/// `innodb_ft_enable_stopword` here; it is global only on MariaDB and counts when
/// a full-text index is made, so `create` sets it (`command.rs`).
const SESSION: &[&str] = &[
    "SET SESSION sql_mode = 'ANSI_QUOTES,STRICT_ALL_TABLES,NO_BACKSLASH_ESCAPES'",
    "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
    "SET SESSION time_zone = '+00:00'",
    "SET SESSION lc_messages = 'en_US'",
];

/// The options of one entry, for the pool.
///
/// # Errors
/// The pool size is not usable.
pub fn options(settings: &Settings) -> Result<Opts, String> {
    // `mysql_async` takes the provider of the process. An error means one is set already.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut builder = OptsBuilder::default()
        .user(Some(settings.user.clone()))
        .pass(settings.password.as_ref().map(|p| p.expose().to_owned()))
        .db_name(Some(settings.database.clone()))
        .init(SESSION.to_vec())
        .stmt_cache_size(STATEMENTS)
        .client_found_rows(true)
        .enable_cleartext_plugin(false)
        // Else a TCP connection is replaced by the socket the server names, without a word.
        .prefer_socket(false)
        .ssl_opts(ssl(settings))
        .pool_opts(pool(settings)?);
    builder = if settings.host.starts_with('/') {
        builder.socket(Some(settings.host.clone()))
    } else {
        builder.ip_or_hostname(settings.host.clone()).tcp_port(settings.port)
    };
    Ok(builder.into())
}

/// TLS: on for every server except when the entry says off. `Auto` checks the server
/// against the built-in public roots; `Ca` checks it against its file only. A Unix
/// socket never leaves the computer and has no server name to check: no TLS.
fn ssl(settings: &Settings) -> Option<SslOpts> {
    if settings.host.starts_with('/') {
        return None;
    }
    match &settings.tls {
        Tls::Off => None,
        Tls::Auto => Some(SslOpts::default()),
        Tls::Ca(path) => Some(
            SslOpts::default()
                .with_root_certs(vec![path.clone().into()])
                .with_disable_built_in_roots(true),
        ),
    }
}

/// The pool: at most `pool` connections, none kept warm, and no reset on return.
/// Our statements never change session settings, so a reset is not needed, and it
/// would clear the prepared statements and the session settings.
fn pool(settings: &Settings) -> Result<PoolOpts, String> {
    let max = usize::try_from(settings.pool).map_err(|_| "the pool size is too large".to_owned())?;
    let constraints = PoolConstraints::new(0, max)
        .ok_or_else(|| format!("[db.{}]: pool must be at least 1", settings.entry))?;
    Ok(PoolOpts::default()
        .with_constraints(constraints)
        .with_reset_connection(false)
        .with_inactive_connection_ttl(IDLE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn settings(tls: Tls) -> Settings {
        Settings {
            entry: String::new(),
            host: "db.example.com".into(),
            port: 3306,
            database: "shop".into(),
            user: "app".into(),
            password: None,
            tls,
            pool: 4,
            wait: Duration::from_secs(2),
            statement: Duration::from_secs(5),
            transaction: Duration::from_secs(10),
        }
    }

    #[test]
    fn tls_off_gives_no_ssl_options() {
        assert!(ssl(&settings(Tls::Off)).is_none());
        assert!(ssl(&settings(Tls::Auto)).is_some());
        assert!(ssl(&settings(Tls::Ca(Path::new("/ca.pem").into()))).is_some());
    }

    #[test]
    fn a_unix_socket_has_no_tls() {
        let mut entry = settings(Tls::Auto);
        entry.host = "/run/mysqld/mysqld.sock".into();
        assert!(ssl(&entry).is_none());
    }

    #[test]
    fn options_build_for_a_remote_entry() {
        assert!(options(&settings(Tls::Auto)).is_ok());
    }
}
