//! `[db]` and `[db.NAME]`: the keys, defaults and checks of 1.0.0 `[database]`.
//! The module gets every entry as pairs of text. The password comes from the
//! vault (`secrets = ["password"]`), so it is a `Secret` that never prints.

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use crate::replica::{Endpoint, endpoints};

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
    /// On this computer without, else with the certificates of the system.
    Auto,
    /// Only for this computer: a server elsewhere must use TLS.
    Off,
    /// The server must show a certificate from this file or signed by one in it.
    Ca(PathBuf),
}

/// One database entry, checked.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `""` for `[db]`, the name for `[db.NAME]`.
    pub entry: String,
    /// A name, an address, or the folder of a Unix socket.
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
    /// Transactions that run longer are logged.
    pub long_transaction: Duration,
    pub(crate) replicas: Vec<Endpoint>,
    pub(crate) replica_max_lag: Duration,
    pub(crate) row_security: bool,
    /// `lock_commit = "early"`, the default: see `early.rs`.
    pub(crate) lock_early: bool,
}

/// Keys that 1.0.0 had and this module does not take yet, with the reason.
const LATER: &[(&str, &str)] = &[
    ("allow_admin_sql", "admin SQL is not in this module; remove allow_admin_sql"),
    ("cache_entries", "the cache is limited by its bytes: remove cache_entries, set cache_bytes"),
    ("cache_max_ttl", "each @cached names its own seconds: remove cache_max_ttl"),
];

impl Settings {
    /// Reads one entry. The message names the key to change.
    ///
    /// # Errors
    /// A key is unknown, a value is out of its range, or a rule of TLS is broken.
    pub fn parse(entry: &str, pairs: &[(String, String)]) -> Result<Self, String> {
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
                "kind" | "host" | "port" | "name" | "user" | "password" | "tls" | "ca" | "encryption_key" | "old_encryption_keys" | "cache_bytes"
                    | "pool" | "wait" | "statement_timeout" | "transaction_timeout"
                    | "long_transaction" | "replicas" | "replica_max_lag" | "row_security" | "lock_commit"
            );
            // The keys about migrations are read by the command.
            if !known && !crate::command::KEYS.contains(&key.as_str()) {
                if let Some((_, why)) = LATER.iter().find(|(k, _)| k == key) {
                    return Err(format!("{here}: {why}"));
                }
                return Err(format!("{here}: unknown key {key}; remove it"));
            }
        }
        v2_db::cache::budget(get("cache_bytes")).map_err(|why| format!("{here}: {why}"))?;
        let kind = get("kind").unwrap_or("postgres");
        if kind != "postgres" {
            return Err(format!("{here}: kind = \"{kind}\" is not PostgreSQL; this module takes only postgres"));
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
        let port = u16::try_from(int(get("port").unwrap_or("5432"), 1, 65_535, &here, "port")?)
            .map_err(|_| format!("{here}: port is too large"))?;
        let pool = int(get("pool").unwrap_or("30"), 1, 1000, &here, "pool")?;
        let wait = seconds(get("wait").unwrap_or("2"), 0.001, 60.0, &here, "wait")?;
        let statement = seconds(get("statement_timeout").unwrap_or("5"), 0.001, 3600.0, &here, "statement_timeout")?;
        let transaction = seconds(get("transaction_timeout").unwrap_or("10"), 0.001, 3600.0, &here, "transaction_timeout")?;
        let long_transaction = seconds(get("long_transaction").unwrap_or("1"), 0.0, 3600.0, &here, "long_transaction")?;
        let password = get("password").filter(|p| !p.is_empty()).map(Secret::new);
        let tls = match (get("tls").unwrap_or("auto"), get("ca")) {
            ("off", Some(_)) => return Err(format!("{here}: `ca` needs TLS. Remove `ca` or tls = \"off\"")),
            ("off", None) => Tls::Off,
            ("auto", None) => Tls::Auto,
            ("auto", Some(path)) => Tls::Ca(PathBuf::from(path)),
            (other, _) => return Err(format!("{here}: tls = \"{other}\" is not auto or off")),
        };
        let replicas = endpoints(get("replicas").unwrap_or("")).map_err(|why| format!("{here}: {why}"))?;
        let replica_max_lag = seconds(get("replica_max_lag").unwrap_or("1"), 0.0, 3600.0, &here, "replica_max_lag")?;
        if replicas.iter().any(|copy| copy.port == port && copy.host.eq_ignore_ascii_case(&host)) {
            return Err(format!("{here}: replicas must not include the primary endpoint"));
        }
        let row_security = match get("row_security") {
            None | Some("false") => false,
            Some("true") => true,
            _ => return Err(format!("{here}: row_security must be true or false")),
        };
        if row_security && !replicas.is_empty() {
            return Err(format!("{here}: remove replicas when row_security is enabled"));
        }
        let lock_early = match get("lock_commit") {
            None | Some("early") => true,
            Some("disk") => false,
            Some(other) => return Err(format!("{here}: lock_commit = \"{other}\" is not early or disk")),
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
            replicas,
            replica_max_lag,
            row_security,
            lock_early,
        };
        if settings.tls == Tls::Off && !settings.is_local() {
            // 1.0.0 only warned in dev; a server elsewhere is never sent in clear text here.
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
    pub fn from_entries(entries: &[(String, Vec<(String, String)>)]) -> Result<Vec<Self>, String> {
        entries
            .iter()
            .map(|(name, pairs)| Self::parse(name, pairs))
            .collect()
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

    #[test]
    fn lock_commit_is_early_unless_it_says_disk() {
        let parse = |word: Option<&str>| {
            let mut pairs = vec![("name".to_owned(), "app".to_owned()), ("user".to_owned(), "app".to_owned())];
            pairs.extend(word.map(|word| ("lock_commit".to_owned(), word.to_owned())));
            Settings::parse("", &pairs).map(|settings| settings.lock_early)
        };
        assert_eq!((parse(None), parse(Some("early")), parse(Some("disk"))), (Ok(true), Ok(true), Ok(false)));
        assert_eq!(parse(Some("fast")), Err("[db]: lock_commit = \"fast\" is not early or disk".to_owned()));
    }
}
