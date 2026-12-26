//! `[db]` and `[db.NAME]` of a MySQL or MariaDB entry: the keys, the defaults and
//! the checks. The password comes from the vault, so it never prints. Relative
//! paths start in the folder of the app.

use std::fmt;
use std::fs::File;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A value that must not reach a log or a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The text, for the one place that sends it to the server.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Protection of the connection to the server. TLS is on unless the entry says off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// On, checked against the built-in public CA certificates.
    Auto,
    /// Off. Only for a server on this computer, and never in the release flavor.
    Off,
    /// On, checked against the certificates of this file only.
    Ca(PathBuf),
}

/// One database entry, checked.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `""` for `[db]`, the name for `[db.NAME]`.
    pub entry: String,
    /// A name, an address, or the path of a Unix socket (starts with `/`).
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<Secret>,
    pub tls: Tls,
    /// The most connections of one entry at the same time.
    pub pool: u32,
    /// How long a request may wait for a free connection.
    pub wait: Duration,
    /// How long one statement may run before it is killed.
    pub statement: Duration,
    /// How long a transaction may stay open.
    pub transaction: Duration,
}

/// Keys of 1.0.0 that this module does not take yet, with the reason.
const LATER: &[(&str, &str)] = &[
    ("long_transaction", "long transactions are not logged by this module yet; remove long_transaction"),
    ("replicas", "read replicas are not in this module yet; remove replicas"),
    ("replica_max_lag", "read replicas are not in this module yet; remove it"),
    ("allow_admin_sql", "admin SQL is not in this module; remove allow_admin_sql"),
    ("encryption_key", "encrypted fields are a separate module; remove encryption_key"),
    ("old_encryption_keys", "encrypted fields are a separate module; remove it"),
    ("cache_entries", "the cache is a separate module; remove cache_entries"),
    ("cache_bytes", "the cache is a separate module; remove cache_bytes"),
    ("cache_max_ttl", "the cache is a separate module; remove cache_max_ttl"),
];

const KNOWN: &[&str] = &[
    "kind", "host", "port", "name", "user", "password", "tls", "ca", "pool", "wait",
    "statement_timeout", "transaction_timeout",
];

impl Settings {
    /// Reads one entry. `folder` is the folder of the app, `flavor` is `dev`, `uat` or `release`.
    ///
    /// # Errors
    /// A key is unknown, a value is out of its range, or a rule of TLS is broken.
    /// The message says what to change.
    pub fn parse(entry: &str, pairs: &[(String, String)], folder: &Path, flavor: &str) -> Result<Self, String> {
        let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
        let get = |key: &str| -> Option<&str> {
            pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
        };
        for (key, _) in pairs {
            if KNOWN.contains(&key.as_str()) || crate::command::KEYS.contains(&key.as_str()) {
                continue;
            }
            if let Some((_, why)) = LATER.iter().find(|(k, _)| k == key) {
                return Err(format!("{here}: {why}"));
            }
            return Err(format!("{here}: unknown key {key}; remove it"));
        }
        let kind = get("kind").unwrap_or("mysql");
        if kind != "mysql" {
            return Err(format!("{here}: kind = \"{kind}\" is not MySQL; this module takes only mysql"));
        }
        let database = get("name").unwrap_or("").to_owned();
        if database.is_empty() {
            return Err(format!("{here} needs name, the database, such as name = \"app\""));
        }
        let user = get("user").unwrap_or("").to_owned();
        if user.is_empty() {
            return Err(format!("{here} needs user, such as user = \"app\""));
        }
        let host = get("host").unwrap_or("127.0.0.1").to_owned();
        let port = u16::try_from(int(get("port").unwrap_or("3306"), 1, 65_535, &here, "port")?)
            .map_err(|_| format!("{here}: port is too large"))?;
        let pool = int(get("pool").unwrap_or("30"), 1, 1000, &here, "pool")?;
        let wait = seconds(get("wait").unwrap_or("2"), 0.001, 60.0, &here, "wait")?;
        let statement = seconds(get("statement_timeout").unwrap_or("5"), 0.001, 3600.0, &here, "statement_timeout")?;
        let transaction = seconds(get("transaction_timeout").unwrap_or("10"), 0.001, 3600.0, &here, "transaction_timeout")?;
        let password = get("password").filter(|p| !p.is_empty()).map(Secret::new);
        let tls = match (get("tls").unwrap_or("auto"), get("ca")) {
            ("off", Some(_)) => return Err(format!("{here}: `ca` needs TLS. Remove `ca` or set tls = \"auto\"")),
            ("off", None) => Tls::Off,
            ("auto", None) => Tls::Auto,
            ("auto", Some(path)) => Tls::Ca(folder.join(path)),
            (other, _) => return Err(format!("{here}: tls = \"{other}\" is not auto or off")),
        };
        if matches!(tls, Tls::Ca(_)) && host.starts_with('/') {
            return Err(format!(
                "{here}: a Unix socket uses no TLS, so `ca` has no use. Remove `ca`"
            ));
        }
        if tls == Tls::Off && flavor == "release" {
            return Err(format!(
                "{here}: MySQL in the release flavor needs TLS. Remove tls = \"off\""
            ));
        }
        if let Tls::Ca(path) = &tls {
            // Read here, so a missing file stops the start and not the first request.
            File::open(path).map_err(|e| format!("{here}: cannot read the CA file {}: {e}", path.display()))?;
        }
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
            // A server elsewhere never gets a sign-in without TLS: 1.0.0 allowed it only in dev.
            return Err(format!(
                "{here}: TLS is off for the database on {}. Use tls = \"auto\"",
                settings.host
            ));
        }
        if settings.password.is_none() && !settings.is_local() {
            return Err(format!(
                "{here}: no password for the database on {}; set password in the vault",
                settings.host
            ));
        }
        Ok(settings)
    }

    /// True when the connection never leaves this computer.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.host.starts_with('/')
            || self.host == "localhost"
            || self
                .host
                .parse()
                .is_ok_and(|address: IpAddr| address.is_loopback())
    }
}

fn int(text: &str, low: i64, high: i64, here: &str, key: &str) -> Result<u32, String> {
    let value: i64 = text
        .parse()
        .map_err(|_| format!("{here}: {key} = {text} is not a whole number"))?;
    if !(low..=high).contains(&value) {
        return Err(format!("{here}: {key} must be from {low} to {high}, got {value}"));
    }
    u32::try_from(value).map_err(|_| format!("{here}: {key} is too large"))
}

fn seconds(text: &str, low: f64, high: f64, here: &str, key: &str) -> Result<Duration, String> {
    let value: f64 = text
        .parse()
        .map_err(|_| format!("{here}: {key} = {text} is not a number of seconds"))?;
    if !value.is_finite() || value < low || value > high {
        return Err(format!("{here}: {key} must be from {low} to {high} seconds, got {text}"));
    }
    Ok(Duration::from_secs_f64(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    fn base() -> Vec<(&'static str, &'static str)> {
        vec![("name", "shop"), ("user", "app"), ("host", "localhost"), ("tls", "off")]
    }

    #[test]
    fn a_local_entry_may_run_without_tls() {
        let parsed = Settings::parse("", &pairs(&base()), Path::new("/app"), "dev");
        assert!(parsed.is_ok(), "{parsed:?}");
    }

    #[test]
    fn release_refuses_tls_off() {
        let error = Settings::parse("", &pairs(&base()), Path::new("/app"), "release").unwrap_err();
        assert!(error.contains("release flavor needs TLS"), "{error}");
    }

    #[test]
    fn a_remote_entry_needs_tls_and_a_password() {
        let mut list = base();
        list.retain(|(k, _)| *k != "host");
        list.push(("host", "db.example.com"));
        let error = Settings::parse("", &pairs(&list), Path::new("/app"), "dev").unwrap_err();
        assert!(error.contains("TLS is off"), "{error}");
        list.retain(|(k, _)| *k != "tls");
        let error = Settings::parse("", &pairs(&list), Path::new("/app"), "dev").unwrap_err();
        assert!(error.contains("no password"), "{error}");
    }

    #[test]
    fn an_old_key_is_refused_with_the_reason() {
        let mut list = base();
        list.push(("replicas", "1"));
        let error = Settings::parse("", &pairs(&list), Path::new("/app"), "dev").unwrap_err();
        assert!(error.contains("read replicas"), "{error}");
    }

    #[test]
    fn a_postgres_kind_is_refused() {
        let mut list = base();
        list.push(("kind", "postgres"));
        let error = Settings::parse("", &pairs(&list), Path::new("/app"), "dev").unwrap_err();
        assert!(error.contains("not MySQL"), "{error}");
    }
}
