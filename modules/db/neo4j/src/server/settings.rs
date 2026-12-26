//! `[db]` and `[db.NAME]` for Neo4j: the keys, defaults and checks of 1.0.0.
//! The module gets every entry as pairs of text. The password comes from the
//! vault (`secrets = ["password"]`), so it is a `Secret` that never prints.

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

/// A value that must not reach a log or a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The text, for the one place that gives it to the client.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Protection of the connection to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// Only for this computer: a server elsewhere must use TLS.
    Off,
    /// TLS, with the certificates of the system.
    System,
    /// TLS, with the certificates of this file only.
    Ca(PathBuf),
}

/// One database entry, checked.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `""` for `[db]`, the name for `[db.NAME]`.
    pub entry: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<Secret>,
    pub tls: Tls,
    /// The most connections of one entry at the same time.
    pub pool: u32,
    /// How long a query may wait for a free connection.
    pub wait: Duration,
    /// How long one statement may run.
    pub statement: Duration,
    /// How long one transaction may stay open on the server.
    pub transaction: Duration,
}

/// Keys that 1.0.0 or the PostgreSQL module have and this module does not take.
const REFUSED: &[(&str, &str)] = &[
    ("migrate_lock_timeout", "a migration here locks no tables: remove migrate_lock_timeout"),
    ("replicas", "read replicas are not in this module; remove replicas"),
    ("replica_max_lag", "read replicas are not in this module; remove it"),
    ("allow_admin_sql", "Neo4j has no SQL; remove allow_admin_sql"),
    ("long_transaction", "long transactions are not logged by this module; remove long_transaction"),
    ("encryption_key", "encrypted fields are a separate module; remove encryption_key"),
    ("old_encryption_keys", "encrypted fields are a separate module; remove it"),
    ("cache_entries", "the cache is a separate module; remove cache_entries"),
    ("cache_bytes", "the cache is a separate module; remove cache_bytes"),
    ("cache_max_ttl", "the cache is a separate module; remove cache_max_ttl"),
];

const KNOWN: &[&str] = &[
    "kind", "host", "port", "name", "user", "password", "tls", "ca", "pool", "wait",
    "statement_timeout", "transaction_timeout", "check", "migrate", "migrate_wait", "migrate_user",
    "migrate_password",
];

impl Settings {
    /// Reads one entry. `folder` is the folder of the app: a relative `ca` starts there.
    ///
    /// # Errors
    /// A key is unknown, a value is out of its range, or a rule of TLS is broken.
    pub fn parse(entry: &str, pairs: &[(String, String)], folder: &Path) -> Result<Self, String> {
        let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        for (key, _) in pairs {
            if !KNOWN.contains(&key.as_str()) {
                let why = REFUSED.iter().find(|(refused, _)| refused == key);
                return Err(match why {
                    Some((_, why)) => format!("{here}: {why}"),
                    None => format!("{here}: unknown key {key}; remove it"),
                });
            }
        }
        let kind = get("kind").unwrap_or("neo4j");
        if kind != "neo4j" {
            return Err(format!("{here}: kind = \"{kind}\" is not Neo4j; this module takes only neo4j"));
        }
        let database = get("name").unwrap_or("").to_owned();
        if database.is_empty() {
            return Err(format!("{here} needs name, the database, such as name = \"neo4j\""));
        }
        let user = get("user").unwrap_or("").to_owned();
        if user.is_empty() {
            return Err(format!("{here} needs user, such as user = \"neo4j\""));
        }
        let host = get("host").unwrap_or("127.0.0.1").to_owned();
        // The host goes into an address; these would change what the address means.
        if host.is_empty() || host.contains(['/', '@', '?', '#', '\\']) || host.contains(char::is_whitespace) {
            return Err(format!("{here}: host = \"{host}\" is not a name or an address"));
        }
        let port = number(get("port").unwrap_or("7687"), 1, 65_535, &here, "port")?;
        let port = u16::try_from(port).map_err(|_| format!("{here}: port is too large"))?;
        let pool = number(get("pool").unwrap_or("30"), 1, 1000, &here, "pool")?;
        let wait = seconds(get("wait").unwrap_or("2"), 60.0, &here, "wait")?;
        let statement = seconds(get("statement_timeout").unwrap_or("5"), 3600.0, &here, "statement_timeout")?;
        let transaction = seconds(get("transaction_timeout").unwrap_or("10"), 3600.0, &here, "transaction_timeout")?;
        let password = get("password").filter(|p| !p.is_empty()).map(Secret::new);
        let tls = match (get("tls").unwrap_or("auto"), get("ca")) {
            ("off", Some(_)) => return Err(format!("{here}: `ca` needs TLS. Remove `ca` or tls = \"off\"")),
            ("off", None) => Tls::Off,
            ("auto", None) => Tls::System,
            ("auto", Some(path)) => Tls::Ca(certificates(&folder.join(path), &here)?),
            (other, _) => return Err(format!("{here}: tls = \"{other}\" is not auto or off")),
        };
        let settings = Self {
            entry: entry.to_owned(),
            host,
            port,
            database,
            user,
            password,
            tls,
            pool,
            wait,
            statement,
            transaction,
        };
        if settings.tls == Tls::Off && !settings.is_local() {
            return Err(format!(
                "{here}: TLS is off for the database on {}. Use tls = \"auto\"",
                settings.host
            ));
        }
        Ok(settings)
    }

    /// True when the connection never leaves this computer.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.host == "localhost" || self.host.parse().is_ok_and(|address: IpAddr| address.is_loopback())
    }
}

/// The path of the `ca` file, after it gave at least one certificate. The client
/// skips what it cannot read, so an empty or wrong file is found here.
fn certificates(path: &Path, here: &str) -> Result<PathBuf, String> {
    let found = CertificateDer::pem_file_iter(path)
        .map_err(|_| format!("{here}: the ca file {} cannot be read", path.display()))?;
    let mut count = 0;
    for certificate in found {
        certificate.map_err(|_| format!("{here}: the ca file {} is damaged", path.display()))?;
        count += 1;
    }
    if count == 0 {
        return Err(format!("{here}: the ca file {} has no certificate in PEM form", path.display()));
    }
    Ok(path.to_owned())
}

fn number(text: &str, low: u32, high: u32, here: &str, key: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|value| (low..=high).contains(value))
        .ok_or_else(|| format!("{here}: {key} must be a whole number from {low} to {high}, got {text}"))
}

fn seconds(text: &str, high: f64, here: &str, key: &str) -> Result<Duration, String> {
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && (0.001..=high).contains(value))
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("{here}: {key} must be from 0.001 to {high} seconds, got {text}"))
}
