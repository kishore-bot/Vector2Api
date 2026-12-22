use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::time::timeout;
use tokio_postgres::Config;
use tokio_postgres::config::SslMode;
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::Error;
use crate::connection::Connection;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Protection of the connection to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// On this computer without, else with the certificates of the system.
    Auto,
    Off,
    /// The server must show a certificate from this file or signed by one in it.
    Ca(PathBuf),
}

/// Where the database is, and the limits of the pool.
#[derive(Clone)]
pub struct Settings {
    /// A name, an address, or the folder of a Unix socket.
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<String>,
    pub tls: Tls,
    /// The most connections at the same time.
    pub size: u32,
    /// How long a query may wait for a free connection.
    pub wait: Duration,
    /// How long one statement may run.
    pub statement: Duration,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Without the password.
        write!(
            f,
            "{}@{}:{}/{}",
            self.user, self.host, self.port, self.database
        )
    }
}

impl Settings {
    /// True if the connection never leaves this computer.
    fn is_local(&self) -> bool {
        self.host.starts_with('/')
            || self.host == "localhost"
            || self
                .host
                .parse()
                .is_ok_and(|address: IpAddr| address.is_loopback())
    }
}

/// Makes connections. Certificates are read once.
pub(crate) struct Connector {
    config: Config,
    tls: MakeRustlsConnect,
}

impl Connector {
    pub(crate) fn new(settings: &Settings, read_only: bool) -> Result<Self, Error> {
        let mut roots = RootCertStore::empty();
        let encrypt = match &settings.tls {
            Tls::Off => false,
            Tls::Auto if settings.is_local() => false,
            Tls::Auto => {
                // A broken certificate in the system's list is not our problem,
                // an empty list is.
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                if roots.is_empty() {
                    return Err(Error::Connect("this system has no CA certificates".into()));
                }
                true
            }
            Tls::Ca(path) => {
                let bad = |e: &dyn fmt::Display| {
                    Error::Connect(format!("cannot read {}: {e}", path.display()))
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
        let mut options = format!(
            "-c statement_timeout={}",
            settings.statement.as_millis().max(1)
        );
        if read_only {
            options.push_str(" -c default_transaction_read_only=on");
        }
        let mut config = Config::new();
        config
            .host(&settings.host)
            .port(settings.port)
            .dbname(&settings.database)
            .user(&settings.user)
            .application_name("vector2")
            // Part of the sign-in, so `RESET ALL` comes back to it. 0 would be no limit.
            .options(options)
            .connect_timeout(CONNECT_TIMEOUT)
            .keepalives_idle(Duration::from_secs(30))
            // Never `Prefer`: that one falls back to plain text in silence.
            .ssl_mode(if encrypt {
                SslMode::Require
            } else {
                SslMode::Disable
            });
        if let Some(password) = &settings.password {
            config.password(password);
        }
        // The provider that the HTTP/3 side uses as well, see v2-transport.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| Error::Connect(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config,
            tls: MakeRustlsConnect::new(tls),
        })
    }

    pub(crate) async fn connect(&self) -> Result<Connection, Error> {
        // The whole sign-in has a limit, not only the first packet.
        timeout(CONNECT_TIMEOUT, self.sign_in())
            .await
            .unwrap_or_else(|_| Err(Error::Connect("the server does not answer".into())))
    }

    async fn sign_in(&self) -> Result<Connection, Error> {
        let failed = |e: tokio_postgres::Error| Error::Connect(reason(&e));
        let (client, driver) = self
            .config
            .connect(self.tls.clone())
            .await
            .map_err(failed)?;
        // It ends when the client is dropped, or when the server hangs up.
        let driver = tokio::spawn(async move { drop(driver.await) });
        Ok(Connection::new(client, driver, self.tls.clone()))
    }
}

/// The message of the error and of what caused it. Never the password:
/// PostgreSQL does not send it back, and the library does not print it.
fn reason(error: &tokio_postgres::Error) -> String {
    if let Some(db) = error.as_db_error() {
        return db.message().into();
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
