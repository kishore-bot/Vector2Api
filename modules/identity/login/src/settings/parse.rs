//! The `[key, value]` pairs of the section, typed.

use v2_sdk::{Args, Error, Settings, Val};

use super::{Config, Keys};
use crate::secret::Secret;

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
            api_keys: false,
            totp: false,
            passkeys: String::new(),
            confirm_mail: false,
            reset_url: None,
            confirm_url: None,
            name: "vector2".into(),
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
            "totp" => self.totp = flag(key, &value)?,
            "confirm_mail" => self.confirm_mail = flag(key, &value)?,
            "tenant" => self.tenant = Some(text(key, value)?),
            "permissions" => self.permissions = list(key, &value)?,
            "origins" => self.origins = list(key, &value)?,
            "access" => self.access = seconds(key, value, 30, 86400)?,
            "refresh" => self.refresh = seconds(key, value, 60, 366 * 86400)?,
            "passkeys" => self.passkeys = text(key, value)?,
            "reset_url" => self.reset_url = Some(text(key, value)?),
            "confirm_url" => self.confirm_url = Some(text(key, value)?),
            "name" => self.name = text(key, value)?,
            "database" => self.database = text(key, value)?,
            "argon_memory_kib" => self.argon_memory_kib = number(key, &value, 19 * 1024, 1024 * 1024)?,
            "argon_rounds" => self.argon_rounds = number(key, &value, 2, 10)?,
            "hashes_at_once" => self.hashes_at_once = number(key, &value, 1, 64)? as usize,
            "flavor" => self.flavor = text(key, value)?,
            "folder" | "secrets" => {}
            "key" => self.keys.key = Some(Secret::new(text(key, value)?)),
            "previous" => self.keys.previous = Some(Secret::new(text(key, value)?)),
            "data" => self.keys.data = Some(Secret::new(text(key, value)?)),
            "previous_data" => self.keys.previous_data = Some(Secret::new(text(key, value)?)),
            _ => return Err(refuse(format!("[login]: unknown key {key}; remove it"))),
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

/// A TOML array of texts. The engine sends an array as its TOML text.
fn list(key: &str, value: &Val) -> Result<Vec<String>, Error> {
    let wrong = || refuse(format!("[login] {key} must be a list of texts, such as {key} = [\"...\"]"));
    let Val::Text(raw) = value else {
        return Err(wrong());
    };
    let table: toml::Table = format!("v = {raw}").parse().map_err(|_| wrong())?;
    let items = table.get("v").and_then(toml::Value::as_array).ok_or_else(wrong)?;
    items.iter().map(|item| item.as_str().map(str::to_owned).ok_or_else(wrong)).collect()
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
