//! The `[key, value]` pairs of the section, typed.

use v2_sdk::{Args, Error, Settings, Val, settings};

use super::{Config, Dpop, Keys};
use crate::secret::Secret;

/// The keys that a developer writes. Secrets come from the vault.
const KEYS: &[&str] = &[
    "sign_up", "cookie", "api_keys", "totp", "confirm_mail", "change_mails", "tenant", "permissions", "origins", "access", "refresh",
    "idle", "publish", "issuer", "dpop",
    "passkeys", "reset_url", "confirm_url", "name", "database", "argon_memory_kib", "argon_rounds", "hashes_at_once",
];

pub(super) fn refuse(text: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", text)
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let Val::List(items) = args.to_val() else {
            return Err(refuse("[login] must be a list of key and value pairs"));
        };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let Val::List(mut pair) = item else {
                return Err(refuse("each [login] setting must be a [key, value] pair"));
            };
            let (Some(value), Some(Val::Text(key)), 0) = (pair.pop(), pair.pop(), pair.len()) else {
                return Err(refuse("each [login] setting needs a text key and a value"));
            };
            pairs.push((key, value));
        }
        Self::from_pairs(pairs)
    }
}

impl Config {
    /// The settings over the pairs. Null values count as not given.
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self::base();
        for (key, value) in pairs {
            if value != Val::Null {
                config.set(&key, value)?;
            }
        }
        config.check_together()?;
        Ok(config)
    }

    fn base() -> Self {
        Self {
            sign_up: false,
            tenant: None,
            permissions: Vec::new(),
            cookie: false,
            origins: Vec::new(),
            access: 15 * 60,
            refresh: 30 * 86400,
            idle: None,
            api_keys: false,
            dpop: Dpop::Off,
            totp: false,
            passkeys: String::new(),
            confirm_mail: false,
            change_mails: true,
            reset_url: None,
            confirm_url: None,
            name: "vector2".into(),
            publish: true,
            issuer: None,
            database: String::new(),
            argon_memory_kib: crate::rules::password::MEMORY_KIB,
            argon_rounds: crate::rules::password::ROUNDS,
            hashes_at_once: 4,
            flavor: String::new(),
            keys: Keys::default(),
        }
    }

    fn set(&mut self, key: &str, value: Val) -> Result<(), Error> {
        match key {
            "sign_up" => self.sign_up = flag(key, &value)?,
            "cookie" => self.cookie = flag(key, &value)?,
            "api_keys" => self.api_keys = flag(key, &value)?,
            "dpop" => {
                self.dpop = match text(key, value)?.as_str() {
                    "off" => Dpop::Off,
                    "optional" => Dpop::Optional,
                    "required" => Dpop::Required,
                    _ => return Err(refuse("[login] dpop is \"off\", \"optional\" or \"required\"")),
                }
            }
            "totp" => self.totp = flag(key, &value)?,
            "confirm_mail" => self.confirm_mail = flag(key, &value)?,
            "change_mails" => self.change_mails = flag(key, &value)?,
            "tenant" => self.tenant = Some(text(key, value)?),
            "permissions" => self.permissions = settings::texts("login", key, value)?,
            "origins" => self.origins = settings::texts("login", key, value)?,
            "access" => self.access = seconds(key, value, 30, 86400)?,
            "refresh" => self.refresh = seconds(key, value, 60, 366 * 86400)?,
            "idle" => self.idle = Some(seconds(key, value, 60, 366 * 86400)?),
            "passkeys" => self.passkeys = text(key, value)?,
            "reset_url" => self.reset_url = Some(text(key, value)?),
            "confirm_url" => self.confirm_url = Some(text(key, value)?),
            "name" => self.name = text(key, value)?,
            "publish" => self.publish = flag(key, &value)?,
            "issuer" => self.issuer = Some(text(key, value)?),
            "database" => self.database = text(key, value)?,
            "argon_memory_kib" => self.argon_memory_kib = number(key, &value, 19 * 1024, 1024 * 1024)?,
            "argon_rounds" => self.argon_rounds = number(key, &value, 2, 10)?,
            "hashes_at_once" => self.hashes_at_once = number(key, &value, 1, 64)? as usize,
            "flavor" => self.flavor = text(key, value)?,
            "folder" => {}
            "key" => self.keys.key = Some(Secret::new(text(key, value)?)),
            "previous" => self.keys.previous = Some(Secret::new(text(key, value)?)),
            "data" => self.keys.data = Some(Secret::new(text(key, value)?)),
            "previous_data" => self.keys.previous_data = Some(Secret::new(text(key, value)?)),
            _ => return Err(settings::unknown("login", key, KEYS)),
        }
        Ok(())
    }
}

fn flag(key: &str, value: &Val) -> Result<bool, Error> {
    match value {
        Val::Bool(flag) => Ok(*flag),
        _ => Err(refuse(format!("[login] {key} must be true or false"))),
    }
}

fn text(key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.is_empty() => Ok(text),
        _ => Err(refuse(format!("[login] {key} must be a text"))),
    }
}

fn number(key: &str, value: &Val, least: u32, most: u32) -> Result<u32, Error> {
    match value {
        Val::Int(found) => u32::try_from(*found).ok().filter(|n| (least..=most).contains(n)),
        _ => None,
    }
    .ok_or_else(|| refuse(format!("[login] {key} must be a whole number from {least} to {most}")))
}

/// `"15m"`, `"12h"` or `"30d"` as seconds, within the limits.
fn seconds(key: &str, value: Val, least: i64, most: i64) -> Result<i64, Error> {
    let wrong = || {
        refuse(format!("[login] {key} is a time such as \"15m\" or \"30d\", from {least} to {most} seconds"))
    };
    let text = text(key, value).map_err(|_| wrong())?;
    crate::rules::duration::parse(&text).filter(|s| (least..=most).contains(s)).ok_or_else(wrong)
}
