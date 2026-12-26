//! `[db]` and `[db.NAME]` for MongoDB: the keys, defaults and checks. The module
//! gets every entry as pairs of text. The password comes from the vault
//! (`secrets = ["password"]`), so it is a `Secret` that never prints.

use std::fmt;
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

/// Protection of the connection to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// TLS is on, with the certificates the driver trusts.
    Auto,
    /// Only for this computer: a server elsewhere must use TLS.
    Off,
    /// The server must show a certificate signed by one in this file.
    Ca(PathBuf),
}

/// One database entry, checked.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `""` for `[db]`, the name for `[db.NAME]`.
    pub entry: String,
    /// A name or an address.
    pub host: String,
    pub port: u16,
    /// The database name. Collections are its collections.
    pub database: String,
    pub user: String,
    pub password: Option<Secret>,
    pub tls: Tls,
    /// The most connections of one entry at the same time.
    pub pool: u32,
    /// How long a request waits for a server, and for a free connection.
    pub wait: Duration,
    /// How long one statement may run.
    pub statement: Duration,
    /// How long one transaction may stay open.
    pub transaction: Duration,
    /// Transactions that run longer are logged.
    pub long_transaction: Duration,
}

/// Keys that 1.0.0 had and this module does not take yet, with the reason.
const LATER: &[(&str, &str)] = &[
    ("replicas", "read replicas are not in this module yet; remove replicas"),
    ("replica_max_lag", "read replicas are not in this module yet; remove it"),
    ("allow_admin_sql", "admin SQL is not in MongoDB; remove allow_admin_sql"),
    ("encryption_key", "encrypted fields are a separate module; remove encryption_key"),
    ("old_encryption_keys", "encrypted fields are a separate module; remove it"),
    ("migrate_lock_timeout", "a migration here locks no tables: remove migrate_lock_timeout"),
    ("cache_entries", "the cache is a separate module; remove cache_entries"),
    ("cache_bytes", "the cache is a separate module; remove cache_bytes"),
    ("cache_max_ttl", "the cache is a separate module; remove cache_max_ttl"),
];

impl Settings {
    /// Reads one entry. The message names the key to change.
    ///
    /// # Errors
    /// A key is unknown, a value is out of its range, or a rule of TLS is broken.
    pub fn parse(entry: &str, pairs: &[(String, String)], folder: &Path) -> Result<Self, String> {
        let here = if entry.is_empty() {
            "[db]".to_owned()
        } else {
            format!("[db.{entry}]")
        };
        let get = |key: &str| -> Option<&str> {
            pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
        };
        for (key, _) in pairs {
            let known = matches!(
                key.as_str(),
                "kind" | "host" | "port" | "name" | "user" | "password" | "tls" | "ca"
                    | "pool" | "wait" | "statement_timeout" | "transaction_timeout"
                    | "long_transaction"
                    | "check" | "migrate" | "migrate_wait" | "migrate_user" | "migrate_password"
            );
            if !known {
                if let Some((_, why)) = LATER.iter().find(|(k, _)| k == key) {
                    return Err(format!("{here}: {why}"));
                }
                return Err(format!("{here}: unknown key {key}; remove it"));
            }
        }
        let kind = get("kind").unwrap_or("mongodb");
        if kind != "mongodb" {
            return Err(format!("{here}: kind = \"{kind}\" is not MongoDB; this module takes only mongodb"));
        }
        let database = get("name").unwrap_or("").to_owned();
        if database.is_empty() {
            return Err(format!("{here} needs name, the database, such as name = \"app\""));
        }
        let user = get("user").unwrap_or("").to_owned();
        let host = get("host").unwrap_or("127.0.0.1").to_owned();
        let port = u16::try_from(int(get("port").unwrap_or("27017"), 1, 65_535, &here, "port")?)
            .map_err(|_| format!("{here}: port is too large"))?;
        let pool = int(get("pool").unwrap_or("30"), 1, 1000, &here, "pool")?;
        let wait = seconds(get("wait").unwrap_or("2"), 0.001, 60.0, &here, "wait")?;
        let statement = seconds(get("statement_timeout").unwrap_or("5"), 0.001, 3600.0, &here, "statement_timeout")?;
        let transaction = seconds(get("transaction_timeout").unwrap_or("10"), 0.001, 3600.0, &here, "transaction_timeout")?;
        let long_transaction = seconds(get("long_transaction").unwrap_or("1"), 0.0, 3600.0, &here, "long_transaction")?;
        let password = get("password").filter(|p| !p.is_empty()).map(Secret::new);
        if user.is_empty() != password.is_none() {
            return Err(format!("{here}: user and password go together. Give both, or neither"));
        }
        let tls = match (get("tls").unwrap_or("auto"), get("ca")) {
            ("off", Some(_)) => return Err(format!("{here}: `ca` needs TLS. Remove `ca` or tls = \"off\"")),
            ("off", None) => Tls::Off,
            ("auto", None) => Tls::Auto,
            // `join` keeps an absolute path as it is.
            ("auto", Some(path)) => Tls::Ca(folder.join(path)),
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
            long_transaction,
        };
        if settings.tls == Tls::Off && !settings.is_local() {
            return Err(format!(
                "{here}: TLS is off for the database on {}. Use tls = \"auto\"",
                settings.host
            ));
        }
        Ok(settings)
    }

    /// Reads every entry: `[db]` as `""`, each `[db.NAME]` by its name.
    ///
    /// # Errors
    /// The first entry that is wrong.
    pub fn from_entries(
        entries: &[(String, Vec<(String, String)>)],
        folder: &Path,
    ) -> Result<Vec<Self>, String> {
        entries.iter().map(|(name, pairs)| Self::parse(name, pairs, folder)).collect()
    }

    /// True when the connection never leaves this computer.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.host == "localhost"
            || self.host.parse().is_ok_and(|address: IpAddr| address.is_loopback())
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
