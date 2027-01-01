//! The section of a broker in vector.toml.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

use v2_sdk::{Error, Val, settings};

/// A value that must never reach a log, an error or a debug print.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// The text, only for the one place that sends it to the broker.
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

#[derive(Clone, Debug)]
pub struct Config {
    /// The install name, for messages.
    pub name: &'static str,
    /// The database entry; it must be that of `[events]`.
    pub database: String,
    /// `host:port` of the brokers.
    pub servers: Vec<String>,
    pub user: Option<String>,
    pub password: Option<Secret>,
    /// TLS is on unless the settings say `tls = false`.
    pub tls: bool,
    /// A certificate authority. It replaces those of the system, except in
    /// RabbitMQ, whose library adds it to them.
    pub ca_file: Option<PathBuf>,
    /// Where stored events go; `{type}` is the event type. "" sends nothing.
    pub send: String,
    /// Where messages come from. Empty receives nothing.
    pub receive: Vec<String>,
    /// The event types that a message from outside may have.
    pub accept: Vec<String>,
    /// Source to tenant; a source may end with `*`. "" is no tenant.
    pub tenants: Vec<(String, String)>,
    /// Signs what is sent and checks what comes in.
    pub secret: Option<Secret>,
    /// The most unsettled messages in one process.
    pub max_open: usize,
    /// Seconds for one send.
    pub send_timeout: u64,
    /// Days that a received id is remembered.
    pub keep_days: i64,
    /// The service of a split app that runs here. Services may share the database,
    /// and each one is a reader of its own at the broker.
    pub service: Option<String>,
    /// The folder of the app.
    pub folder: PathBuf,
    extra: HashMap<String, String>,
    flavor: String,
}

impl Config {
    /// A setting of this broker alone, or `default`.
    #[must_use]
    pub fn extra<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.extra.get(key).map_or(default, String::as_str)
    }

    /// The name of the app at the broker, from the setting `key`: programs with one
    /// name share the messages. Each service of a split app has its own.
    #[must_use]
    pub fn reader(&self, key: &str) -> String {
        let name = self.extra(key, "vector2");
        self.service.as_ref().map_or_else(|| name.to_owned(), |service| format!("{name}-{service}"))
    }

    /// The tenant that the map gives this source; the longest match counts.
    #[must_use]
    pub fn tenant_of(&self, source: &str) -> Option<&str> {
        let exact = self.tenants.iter().find(|(from, _)| from == source);
        let prefix = || {
            let found = self.tenants.iter().filter_map(|(from, to)| {
                let start = from.strip_suffix('*').filter(|start| source.starts_with(start))?;
                Some((start.len(), to.as_str()))
            });
            found.max_by_key(|(length, _)| *length).map(|(_, to)| to)
        };
        exact.map(|(_, to)| to.as_str()).or_else(prefix)
    }

    /// Outside `dev`, an app that reads names itself. Readers of one name share the
    /// messages: two apps with the same default would each get only a part, and
    /// neither would be told.
    ///
    /// # Errors
    /// The app reads and has no name of its own; the text says what to write.
    pub fn own_name(&self, key: &str, reads: bool) -> Result<(), Error> {
        if !reads || self.flavor == "dev" || self.extra.contains_key(key) {
            return Ok(());
        }
        Err(self.refuse(format!(
            "reads messages, so set {key} to a name of this app, such as {key} = \"shop\". Programs with the same \
             name share the messages, each gets only a part. It was \"vector2\" up to now: write {key} = \
             \"vector2\" to go on where this app stopped, if no other app uses that name"
        )))
    }

    fn refuse(&self, message: impl fmt::Display) -> Error {
        Error::refused("E_VALIDATION", format!("[{}] {message}", self.name))
    }

    /// A refusal that starts with the section, for the checks of a broker.
    #[must_use]
    pub fn wrong(&self, message: &str) -> Error {
        self.refuse(message)
    }

    fn empty(name: &'static str) -> Self {
        Self {
            name,
            database: String::new(),
            servers: Vec::new(),
            user: None,
            password: None,
            tls: true,
            ca_file: None,
            send: String::new(),
            receive: Vec::new(),
            accept: Vec::new(),
            tenants: Vec::new(),
            secret: None,
            max_open: 16,
            send_timeout: 10,
            keep_days: 7,
            service: None,
            folder: PathBuf::new(),
            extra: HashMap::new(),
            flavor: "dev".into(),
        }
    }

    /// The `[key, value]` pairs of a section, checked. `keys` are those of the
    /// broker alone.
    ///
    /// # Errors
    /// A setting is unknown or wrong; the text says what to write.
    pub fn from_pairs(
        name: &'static str,
        keys: &[&str],
        pairs: Vec<(String, Val)>,
    ) -> Result<Self, Error> {
        let mut made = Self::empty(name);
        for (key, value) in pairs {
            let key = key.as_str();
            match key {
                "folder" => made.folder = PathBuf::from(settings::text(name, key, value)?),
                "flavor" => made.flavor = settings::text(name, key, value)?,
                "service" => made.service = Some(settings::text(name, key, value)?),
                // "" is `[db]`, as in `[events]`.
                "database" => match value {
                    Val::Text(entry) => made.database = entry,
                    _ => return Err(made.refuse("database is the name of an entry of [db]")),
                },
                "servers" => made.servers = settings::texts(name, key, value)?,
                "user" => made.user = Some(settings::text(name, key, value)?),
                "password" => made.password = Some(Secret(settings::text(name, key, value)?)),
                "secret" => made.secret = Some(Secret(settings::text(name, key, value)?)),
                "tls" => made.tls = settings::bool(name, key, &value)?,
                "ca_file" => made.ca_file = Some(PathBuf::from(settings::text(name, key, value)?)),
                "send" => made.send = settings::text(name, key, value)?,
                "receive" => made.receive = settings::texts(name, key, value)?,
                "accept" => made.accept = settings::texts(name, key, value)?,
                "tenants" => made.tenants = made.map(settings::texts(name, key, value)?)?,
                "max_open" => made.max_open = settings::int(name, key, &value, 1..=100)? as usize,
                "send_timeout" => made.send_timeout = settings::int(name, key, &value, 1..=30)? as u64,
                "keep_days" => made.keep_days = settings::int(name, key, &value, 1..=365)?,
                _ if keys.contains(&key) => {
                    let text = settings::text(name, key, value)?;
                    made.extra.insert(key.to_owned(), text);
                }
                _ => {
                    let mut known = vec![
                        "database", "servers", "user", "password", "tls", "ca_file", "send", "receive", "accept",
                        "tenants", "secret", "max_open", "send_timeout", "keep_days",
                    ];
                    known.extend(keys);
                    return Err(settings::unknown(name, key, &known));
                }
            }
        }
        if let Some(path) = made.ca_file.take() {
            made.ca_file = Some(made.folder.join(path));
        }
        made.check()?;
        Ok(made)
    }

    fn map(&self, items: Vec<String>) -> Result<Vec<(String, String)>, Error> {
        items
            .into_iter()
            .map(|item| match item.split_once('=') {
                Some((from, to)) if !from.trim().is_empty() && to.trim().len() <= 255 => {
                    Ok((from.trim().to_owned(), to.trim().to_owned()))
                }
                _ => Err(self.refuse("tenants is a list such as [\"orders=acme\"]; \"news=\" is no tenant")),
            })
            .collect()
    }

    fn check(&self) -> Result<(), Error> {
        if self.servers.is_empty() {
            return Err(self.refuse("needs servers, such as servers = [\"broker.example:9093\"]"));
        }
        // An address with a user in it would reach logs.
        let plain = |server: &String| server.contains(':') && !server.contains(['@', '/', '?', ' ']);
        if !self.servers.iter().all(plain) {
            return Err(self.refuse("servers holds only host:port. Put a login in user and password"));
        }
        if self.user.is_some() != self.password.is_some() {
            return Err(self.refuse("needs both user and password, or neither"));
        }
        let local = |server: &String| {
            let host = server.rsplit_once(':').map_or("", |(host, _)| host);
            ["localhost", "127.0.0.1", "[::1]"].contains(&host)
        };
        if !self.tls && self.password.is_some() && !self.servers.iter().all(local) {
            return Err(self.refuse("sends the password only over TLS. Remove tls = false"));
        }
        if self.secret.as_ref().is_some_and(|secret| secret.expose().len() < 32) {
            return Err(self.refuse("secret must have at least 32 characters"));
        }
        if !self.receive.is_empty() && self.accept.is_empty() {
            return Err(self.refuse("with receive, say which event types may come in: accept = [\"Paid\"]"));
        }
        if !self.receive.is_empty() && self.tenants.is_empty() && self.secret.is_none() {
            return Err(self.refuse("with receive, set tenants (source to tenant) or secret (signed messages)"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Config;
    use v2_sdk::Val;

    fn read(more: &[(&str, Val)]) -> Result<Config, v2_sdk::Error> {
        let mut pairs = vec![("servers".to_owned(), Val::list([Val::from("broker:9092")]))];
        pairs.extend(more.iter().map(|(key, value)| ((*key).to_owned(), value.clone())));
        Config::from_pairs("kafka", &["group"], pairs)
    }

    #[test]
    fn tls_is_on_and_a_password_never_goes_in_plain_text() {
        assert!(read(&[]).expect("good").tls);
        let login = [("user", Val::from("u")), ("password", Val::from("p")), ("tls", Val::Bool(false))];
        assert!(read(&login).is_err());
        assert!(read(&[("servers", Val::list([Val::from("u:p@broker:9092")]))]).is_err());
    }

    #[test]
    fn a_source_gets_the_tenant_of_its_longest_match() {
        let map = Val::list([Val::from("orders.*=a"), Val::from("orders.eu.*=b"), Val::from("news=")]);
        let config = read(&[("tenants", map)]).expect("good");
        assert_eq!(config.tenant_of("orders.eu.paid"), Some("b"));
        assert_eq!(config.tenant_of("orders.us"), Some("a"));
        assert_eq!(config.tenant_of("news"), Some(""));
        assert_eq!(config.tenant_of("other"), None);
    }

    #[test]
    fn each_service_of_a_split_app_reads_under_its_own_name() {
        assert_eq!(read(&[("group", Val::from("shop"))]).expect("good").reader("group"), "shop");
        let split = read(&[("service", Val::from("billing"))]).expect("good");
        assert_eq!(split.reader("group"), "vector2-billing");
    }

    #[test]
    fn outside_dev_an_app_that_reads_names_itself() {
        let made = |flavor: &str, group: Option<&str>| {
            let mut pairs = vec![
                ("servers".to_owned(), Val::list([Val::from("broker.example:9092")])),
                ("flavor".to_owned(), Val::from(flavor)),
            ];
            pairs.extend(group.map(|name| ("group".to_owned(), Val::from(name))));
            Config::from_pairs("kafka", &["group"], pairs).expect("good")
        };
        for flavor in ["uat", "release"] {
            let error = made(flavor, None).own_name("group", true).expect_err("no name");
            let text = error.message().to_owned();
            assert!(text.contains("group = \"shop\"") && text.contains("group = \"vector2\""), "{text}");
            assert!(made(flavor, None).own_name("group", false).is_ok(), "it only sends");
            assert!(made(flavor, Some("vector2")).own_name("group", true).is_ok(), "said on purpose");
        }
        assert!(made("dev", None).own_name("group", true).is_ok());
    }
}
