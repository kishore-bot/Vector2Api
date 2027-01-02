//! `[cache]`: the server that workers and machines share. The engine reads it,
//! takes the password from the vault and gives it on as pairs of text.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::{Log, Login, link::Link, redis};

/// The keys of `[cache]`.
const KEYS: [&str; 12] =
    ["kind", "url", "host", "port", "user", "password", "tls", "ca_file", "prefix", "check", "max_value", "timeout"];

#[derive(Clone)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    password: Option<String>,
    pub tls: bool,
    pub ca_file: Option<PathBuf>,
    /// Stands before every key, so that two apps on one server stay apart.
    pub prefix: String,
    /// How long a worker trusts what it knows before it asks the server again.
    pub check: Duration,
    /// The most bytes of one answer that the server keeps.
    pub max_value: usize,
    /// The longest one command may hold a request.
    pub timeout: Duration,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // No password and no address: both may be private.
        write!(f, "Settings {{ prefix: {:?}, tls: {} }}", self.prefix, self.tls)
    }
}

fn number(text: &str, least: f64, most: f64, key: &str) -> Result<f64, String> {
    let value = text.parse::<f64>().ok().filter(|value| *value >= least && *value <= most);
    value.ok_or_else(|| format!("[cache] {key} must be a number from {least} to {most}"))
}

/// `redis://host:port` or `rediss://host:port`, without a login.
fn from_url(url: &str) -> Result<(String, u16, bool), String> {
    let wrong = || "[cache] url is redis://host:port or rediss://host:port; put a login in user and password".to_owned();
    let (tls, rest) = match url.split_once("://") {
        Some(("redis" | "valkey", rest)) => (false, rest),
        Some(("rediss" | "valkeys", rest)) => (true, rest),
        _ => return Err(wrong()),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['@', '/', '?', ' ']) {
        return Err(wrong());
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, port.parse().map_err(|_| wrong())?),
        _ => (rest, 6379),
    };
    if host.is_empty() {
        return Err(wrong());
    }
    Ok((host.to_owned(), port, tls))
}

fn local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

impl Settings {
    /// # Errors
    /// A key is unknown or a value is wrong; the text says what to write.
    pub fn from_pairs(pairs: &[(String, String)]) -> Result<Self, String> {
        if let Some((key, _)) = pairs.iter().find(|(key, _)| !KEYS.contains(&key.as_str())) {
            return Err(format!("[cache] has {key}, which is unknown. Known keys: {}", KEYS.join(", ")));
        }
        let get = |key: &str| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
        if !matches!(get("kind"), Some("redis" | "valkey")) {
            return Err("[cache] kind must be \"redis\" (Valkey too)".to_owned());
        }
        let tls = match get("tls") {
            None => None,
            Some("true") => Some(true),
            Some("false") => Some(false),
            Some(_) => return Err("[cache] tls must be true or false".to_owned()),
        };
        let (host, port, tls) = match (get("url"), get("host")) {
            (Some(url), None) if get("port").is_none() && tls.is_none() => from_url(url)?,
            (Some(_), _) => return Err("[cache] url says host, port and tls; remove the other keys".to_owned()),
            (None, Some(host)) => {
                let port = number(get("port").unwrap_or("6379"), 1.0, 65_535.0, "port")? as u16;
                (host.to_owned(), port, tls.unwrap_or(!local(host)))
            }
            (None, None) => return Err("[cache] needs url = \"rediss://host:6379\" or host".to_owned()),
        };
        let prefix = get("prefix").unwrap_or("");
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if prefix.is_empty() || prefix.len() > 64 || !prefix.chars().all(plain) {
            return Err("[cache] needs prefix, such as prefix = \"shop\": 1 to 64 letters, digits, - _ or . \
                        Each app and each environment on one server needs its own"
                .to_owned());
        }
        let user = get("user").map(str::to_owned);
        let password = get("password").filter(|text| !text.is_empty()).map(str::to_owned);
        if user.is_some() && password.is_none() {
            return Err("[cache] has user but no password. Store it with `vector2 secrets set cache.password`".to_owned());
        }
        if !tls && password.is_some() && !local(&host) {
            return Err("[cache] sends the password only over TLS. Use rediss:// or tls = true".to_owned());
        }
        Ok(Self {
            host,
            port,
            user,
            password,
            tls,
            ca_file: get("ca_file").map(PathBuf::from),
            prefix: prefix.to_owned(),
            check: Duration::from_secs_f64(number(get("check").unwrap_or("1"), 0.0, 60.0, "check")?),
            max_value: number(get("max_value").unwrap_or("262144"), 0.0, 1_048_576.0, "max_value")? as usize,
            timeout: Duration::from_secs_f64(number(get("timeout").unwrap_or("0.05"), 0.005, 5.0, "timeout")?),
        })
    }

    /// The connection of these settings; it connects at its first command.
    ///
    /// # Errors
    /// The certificate file cannot be read.
    pub fn link(&self, log: Log) -> Result<Link, String> {
        Ok(Link::new(self.client()?, self.timeout, log))
    }

    /// A client of the server of these settings. Nothing is connected yet.
    ///
    /// # Errors
    /// The certificate file cannot be read.
    pub fn client(&self) -> Result<redis::Client, String> {
        let login = Login { user: self.user.as_deref(), password: self.password.as_deref() };
        let client = crate::client(&self.host, self.port, self.tls, &login, self.ca_file.as_deref());
        client.ok_or_else(|| "[cache] ca_file cannot be read".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    fn read(more: &[(&str, &str)]) -> Result<Settings, String> {
        let mut pairs = vec![("kind".to_owned(), "redis".to_owned()), ("prefix".to_owned(), "a".to_owned())];
        pairs.extend(more.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        Settings::from_pairs(&pairs)
    }

    #[test]
    fn a_password_never_goes_in_plain_text_to_another_computer() {
        assert!(read(&[("host", "cache.example")]).expect("good").tls);
        assert!(!read(&[("host", "127.0.0.1")]).expect("good").tls);
        assert!(read(&[("url", "redis://cache.example:6379"), ("password", "p")]).is_err());
        assert!(read(&[("url", "rediss://cache.example"), ("password", "p")]).is_ok());
        assert!(read(&[("url", "rediss://u:p@cache.example")]).is_err());
        assert!(read(&[("host", "h"), ("unknown", "1")]).is_err());
        assert!(!format!("{:?}", read(&[("host", "h"), ("password", "secret")]).expect("good")).contains("secret"));
    }
}
