//! The `[mail]` section: the relay, the login and the size limits. Keys, defaults and
//! ranges follow 1.0.0 `mail/settings.py`, with the changes listed in `lib.rs`.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use v2_sdk::{Args, Error, Settings, Val};

use crate::address::plain_address;
use crate::secret::Secret;

/// The largest message the job store of 1.0.0 could hold; the default for the limit.
pub(crate) const MAX_MESSAGE: usize = 40 * 1024;

/// How the connection is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tls {
    /// Port 587 by default: plain text, then STARTTLS before any command with a secret.
    Starttls,
    /// Port 465 by default: TLS from the first byte.
    Implicit,
    /// No TLS. Only for a relay on this computer (an IP literal on loopback), never with a login.
    Plain,
}

#[derive(Clone)]
pub struct Login {
    pub(crate) user: String,
    pub(crate) password: Secret,
}

#[derive(Clone)]
pub struct MailSettings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: Tls,
    pub(crate) login: Option<Login>,
    pub(crate) sender: String,
    pub(crate) ca_file: Option<PathBuf>,
    pub(crate) timeout: Duration,
    pub(crate) max_recipients: usize,
    pub(crate) max_message_bytes: usize,
    pub(crate) max_attachment_bytes: usize,
}

impl Settings for MailSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut pairs = pairs_of(args)?;
        // The engine gives every module these two first. Mail needs neither.
        pairs.retain(|(key, _)| !matches!(key.as_str(), "folder" | "flavor"));
        Self::from_pairs(pairs)
    }
}

impl MailSettings {
    /// The rules, over the `[key, value]` pairs. Null values count as not given.
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let pairs: Vec<(String, Val)> =
            pairs.into_iter().filter(|(_, v)| *v != Val::Null).collect();
        for (key, _) in &pairs {
            if key.starts_with("inbound") {
                return Err(setting(
                    "[mail]: inbound mail is not in this module yet; remove the inbound keys",
                ));
            }
            if !KNOWN.contains(&key.as_str()) {
                return Err(setting(&format!("[mail]: unknown key {key}; remove it")));
            }
        }
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v);

        let host = match get("host") {
            Some(Val::Text(text)) if valid_host(text) => text.clone(),
            _ => {
                return Err(setting(
                    "[mail] needs host, the relay's name such as smtp.example.com",
                ));
            }
        };
        let tls = match get("tls") {
            None => Tls::Starttls,
            Some(Val::Text(text)) => match text.as_str() {
                "starttls" => Tls::Starttls,
                "implicit" => Tls::Implicit,
                "none" => Tls::Plain,
                _ => {
                    return Err(setting(
                        "[mail] tls must be \"starttls\", \"implicit\" or \"none\"",
                    ));
                }
            },
            Some(_) => return Err(setting("[mail] tls must be text")),
        };
        let default_port = if tls == Tls::Implicit { 465 } else { 587 };
        let port = match get("port") {
            None => default_port,
            Some(value) => u16::try_from(int(value, "port")?)
                .ok()
                .filter(|n| *n >= 1)
                .ok_or_else(|| setting("[mail] port must be from 1 to 65535"))?,
        };
        if tls == Tls::Starttls && port == 465 {
            return Err(setting(
                "[mail]: port 465 uses implicit TLS. Set tls = \"implicit\"",
            ));
        }
        let local = is_loopback_literal(&host);
        if tls == Tls::Plain && !local {
            return Err(setting(
                "[mail]: tls = \"none\" is only for a relay on this computer, such as 127.0.0.1",
            ));
        }
        let login = match (get("username"), get("password")) {
            (None, None) if local => None,
            (None, None) => {
                return Err(setting(
                    "[mail] needs username and password for a relay that is not on this computer",
                ));
            }
            (Some(Val::Text(user)), Some(Val::Text(password)))
                if !user.is_empty() && !password.is_empty() =>
            {
                if tls == Tls::Plain {
                    return Err(setting(
                        "[mail] sends the password only over TLS. Use tls = \"starttls\"",
                    ));
                }
                Some(Login {
                    user: user.clone(),
                    password: Secret::new(password.clone()),
                })
            }
            _ => {
                return Err(setting(
                    "[mail] needs both username and password, or neither",
                ));
            }
        };
        let sender = match get("sender") {
            Some(Val::Text(text)) => plain_address(text, "[mail].sender").map_err(|_| {
                setting("[mail].sender needs one plain address such as noreply@example.com")
            })?,
            _ => {
                return Err(setting(
                    "[mail] needs sender, one plain address such as noreply@example.com",
                ));
            }
        };
        if get("verify_certificates").is_some_and(|value| *value != Val::Bool(true)) {
            return Err(setting(
                "[mail]: certificates are always checked. Remove verify_certificates",
            ));
        }
        let ca_file = match get("ca_file") {
            None => None,
            Some(Val::Text(path)) if !path.is_empty() => Some(PathBuf::from(path)),
            Some(_) => return Err(setting("[mail].ca_file must be a file path")),
        };
        let timeout = match get("timeout") {
            None => Duration::from_secs(20),
            Some(value) => Duration::from_secs_f64(seconds(value)?),
        };
        let max_recipients = ranged(get("max_recipients"), "max_recipients", 1, 100, 50)?;
        let max_message_bytes = ranged(
            get("max_message_bytes"),
            "max_message_bytes",
            1024,
            MAX_MESSAGE,
            MAX_MESSAGE,
        )?;
        let max_attachment_bytes = ranged(
            get("max_attachment_bytes"),
            "max_attachment_bytes",
            1,
            MAX_MESSAGE,
            // Base64 makes a third more, so this still fits `max_message_bytes` with a body.
            28 * 1024,
        )?;
        if max_attachment_bytes > max_message_bytes {
            return Err(setting(
                "[mail]: max_attachment_bytes cannot be more than max_message_bytes",
            ));
        }
        Ok(Self {
            host,
            port,
            tls,
            login,
            sender,
            ca_file,
            timeout,
            max_recipients,
            max_message_bytes,
            max_attachment_bytes,
        })
    }
}

/// The `[key, value]` pairs of the section, with a text key each.
fn pairs_of(args: Args<'_>) -> Result<Vec<(String, Val)>, Error> {
    let Val::List(items) = args.to_val() else {
        return Err(setting("[mail] must be a list of key and value pairs"));
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Val::List(mut pair) if pair.len() == 2 => {
                let value = pair.pop().unwrap_or(Val::Null);
                match pair.pop() {
                    Some(Val::Text(key)) => pairs.push((key, value)),
                    _ => return Err(setting("each [mail] setting needs a text key")),
                }
            }
            _ => return Err(setting("each [mail] setting must be a [key, value] pair")),
        }
    }
    Ok(pairs)
}

const KNOWN: &[&str] = &[
    "host",
    "port",
    "tls",
    "username",
    "password",
    "sender",
    "verify_certificates",
    "ca_file",
    "timeout",
    "max_recipients",
    "max_message_bytes",
    "max_attachment_bytes",
];

fn setting(text: &str) -> Error {
    Error::refused("E_VALIDATION", text)
}

fn int(value: &Val, key: &str) -> Result<i64, Error> {
    match value {
        Val::Int(number) => Ok(*number),
        _ => Err(setting(&format!("[mail].{key} must be a whole number"))),
    }
}

fn ranged(
    value: Option<&Val>,
    key: &str,
    low: i64,
    high: usize,
    default: usize,
) -> Result<usize, Error> {
    let Some(value) = value else {
        return Ok(default);
    };
    let number = int(value, key)?;
    if (low..=high as i64).contains(&number) {
        Ok(number as usize)
    } else {
        Err(setting(&format!(
            "[mail].{key} must be from {low} to {high}"
        )))
    }
}

fn seconds(value: &Val) -> Result<f64, Error> {
    let number = match value {
        Val::Float(number) => *number,
        Val::Int(number) => *number as f64,
        _ => return Err(setting("[mail].timeout must be a number of seconds")),
    };
    if number.is_finite() && (1.0..=120.0).contains(&number) {
        Ok(number)
    } else {
        Err(setting("[mail].timeout must be from 1 to 120 seconds"))
    }
}

/// An IP literal or an ASCII host name. No spaces, no slashes, no brackets. Empty is not a host.
fn valid_host(text: &str) -> bool {
    if text.parse::<IpAddr>().is_ok() {
        return true;
    }
    !text.is_empty()
        && text.len() <= 253
        && !text.starts_with('.')
        && !text.ends_with('.')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

fn is_loopback_literal(text: &str) -> bool {
    text.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}
