//! Makes connections for one entry. Certificates are read once, at startup.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::time::timeout;
use tokio_postgres::config::SslMode;
use tokio_postgres::Config;
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::conn::Conn;
use crate::settings::{Settings, Tls};

/// The whole sign-in has this limit, not only the first packet.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Connector {
    config: Config,
    tls: MakeRustlsConnect,
}

impl Connector {
    /// # Errors
    /// The certificates cannot be read, or this system has none.
    pub(crate) fn new(settings: &Settings, read_only: bool) -> Result<Self, String> {
        Self::open(settings, read_only, "pg_catalog,public,pg_temp")
    }

    /// Use public for unqualified DDL. PostgreSQL still searches pg_catalog
    /// first when it is absent from the explicit path.
    pub(crate) fn migration(settings: &Settings) -> Result<Self, String> {
        Self::open(settings, false, "public,pg_temp")
    }

    fn open(settings: &Settings, read_only: bool, search_path: &str) -> Result<Self, String> {
        let mut roots = RootCertStore::empty();
        let encrypt = match &settings.tls {
            Tls::Off => false,
            Tls::Auto if settings.is_local() => false,
            Tls::Auto => {
                // A broken certificate in the system's list is not our problem; an empty list is.
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                if roots.is_empty() {
                    return Err(format!("[db.{}]: this system has no CA certificates", settings.entry));
                }
                true
            }
            Tls::Ca(path) => {
                let bad = |e: &dyn fmt::Display| {
                    format!("[db.{}]: cannot read the CA file: {e}", settings.entry)
                };
                for cert in CertificateDer::pem_file_iter(path).map_err(|e| bad(&e))? {
                    let cert = cert.map_err(|e| bad(&e))?;
                    roots.add(cert).map_err(|e| bad(&e))?;
                }
                if roots.is_empty() {
                    return Err(bad(&"no certificate in the file"));
                }
                true
            }
        };
        let mut config = Config::new();
        config
            .host(&settings.host)
            .port(settings.port)
            .dbname(&settings.database)
            .user(&settings.user)
            .application_name("vector2")
            // Part of the sign-in, so `RESET ALL` comes back to it. 0 would mean no limit.
            .options(statement_options(settings.statement.as_millis().max(1), read_only, settings.row_security, search_path))
            .connect_timeout(CONNECT_TIMEOUT)
            .keepalives_idle(Duration::from_secs(30))
            // Never `Prefer`: that one falls back to plain text in silence.
            .ssl_mode(if encrypt { SslMode::Require } else { SslMode::Disable });
        if let Some(password) = &settings.password {
            config.password(password.expose());
        } else if !settings.is_local() {
            return Err(format!(
                "[db.{}]: no password for the database on {}; set password in the vault",
                settings.entry, settings.host
            ));
        }
        // The provider that the HTTP/3 side uses as well.
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config,
            tls: MakeRustlsConnect::new(tls),
        })
    }

    /// # Errors
    /// The server does not answer in time, or refuses the sign-in. The text is for the log.
    pub(crate) async fn connect(&self) -> Result<Conn, String> {
        match timeout(CONNECT_TIMEOUT, self.sign_in()).await {
            Ok(answer) => answer,
            Err(_) => Err("the server does not answer".to_owned()),
        }
    }

    async fn sign_in(&self) -> Result<Conn, String> {
        let (client, driver) = self
            .config
            .connect(self.tls.clone())
            .await
            .map_err(|e| reason(&e))?;
        // It ends when the client is dropped, or when the server hangs up.
        let driver = tokio::spawn(async move {
            drop(driver.await);
        });
        Ok(Conn::new(client, driver, self.tls.clone()))
    }
}

/// The server settings of every connection: the statement limit, and read only
/// when the transaction says so.
fn statement_options(millis: u128, read_only: bool, row_security: bool, search_path: &str) -> String {
    let mut options = format!("-c statement_timeout={millis}");
    if read_only {
        options.push_str(" -c default_transaction_read_only=on");
    }
    if row_security {
        use std::fmt::Write as _;
        let _ = write!(options, " -c row_security=on -c vector2.tenant= -c search_path={search_path}");
    }
    options
}

/// The message of the server, or the chain of causes. Never the password.
fn reason(error: &tokio_postgres::Error) -> String {
    if let Some(db) = error.as_db_error() {
        return db.message().to_owned();
    }
    let mut text = error.to_string();
    let mut next = std::error::Error::source(error);
    while let Some(cause) = next {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text = format!("{text}: {cause_text}");
        }
        next = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::statement_options;

    #[test]
    fn row_security_separates_runtime_and_migration_search_paths() {
        let runtime = statement_options(5000, false, true, "pg_catalog,public,pg_temp");
        let migration = statement_options(5000, false, true, "public,pg_temp");
        assert!(runtime.ends_with("search_path=pg_catalog,public,pg_temp"));
        assert!(migration.ends_with("search_path=public,pg_temp"));
        assert!(runtime.contains("row_security=on -c vector2.tenant="));
        assert_eq!(statement_options(5000, false, false, "public"), "-c statement_timeout=5000");
    }
}
