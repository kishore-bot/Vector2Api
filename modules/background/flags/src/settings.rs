//! Values in [flags] can override declared defaults for a deployment flavor.

use std::collections::HashMap;
use std::time::Duration;
use v2_sdk::{Args, Error, Settings, Val, settings};

pub(crate) type Defaults = HashMap<String, u8>;
const MAX_FLAGS: usize = 256;
const RESERVED: &[&str] = &["database", "namespace", "refresh_ms", "folder", "flavor", "kind", "entries"];

/// Settings are fixed when the worker opens the module.
pub struct Config {
    pub(crate) database: String,
    pub(crate) namespace: String,
    pub(crate) refresh: Duration,
    overrides: Defaults,
}

pub(crate) fn valid_name(name: &str) -> bool {
    name.len() <= 64 && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn bad(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

fn add(flags: &mut Defaults, name: String, value: Val) -> Result<(), Error> {
    if !valid_name(&name) || RESERVED.contains(&name.as_str()) {
        return Err(bad("use a non-reserved flag name of up to 64 lowercase letters, digits and underscores starting with a letter"));
    }
    let percent = match value {
        Val::Bool(enabled) => u8::from(enabled) * 100,
        Val::Int(n @ 0..=100) => n as u8,
        _ => return Err(bad(format!("set flag {name} to true, false or a whole percent from 0 to 100"))),
    };
    if flags.len() >= MAX_FLAGS || flags.insert(name, percent).is_some() {
        return Err(bad("declare at most 256 flags and give each a distinct name"));
    }
    Ok(())
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::read(settings::pairs("flags", args)?)
    }
}

impl Config {
    fn read(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self {
            database: String::new(),
            namespace: String::new(),
            refresh: Duration::from_secs(2),
            overrides: Defaults::new(),
        };
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "database" => config.database = settings::text("flags", &key, value)?,
                "namespace" => config.namespace = settings::text("flags", &key, value)?,
                "refresh_ms" => {
                    let ms = settings::int("flags", &key, &value, 100..=60_000)?;
                    config.refresh = Duration::from_millis(ms as u64);
                }
                _ => add(&mut config.overrides, key, value)?,
            }
        }
        if !valid_name(&config.namespace) {
            return Err(bad("set [flags] namespace to a stable app name such as shop"));
        }
        Ok(config)
    }

    pub(crate) fn declare(&self, fields: Vec<(String, Val)>) -> Result<Defaults, Error> {
        if fields.is_empty() {
            return Err(bad("inject a class marked @flags with at least one flag"));
        }
        let mut defaults = Defaults::new();
        for (name, value) in fields {
            add(&mut defaults, name, value)?;
        }
        for (name, value) in &self.overrides {
            let slot = defaults.get_mut(name).ok_or_else(|| {
                bad(format!("unknown flag {name} in [flags]. Declare it on the injected class or remove the setting"))
            })?;
            *slot = *value;
        }
        Ok(defaults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_declared_flags_can_have_overrides() {
        let config = Config::read(vec![
            ("namespace".into(), Val::from("shop")),
            ("search".into(), Val::Int(50)),
        ]).expect("config");
        assert!(config.declare(vec![("other".into(), Val::Bool(true))]).is_err());
        let flags = config.declare(vec![("search".into(), Val::Bool(false))]).expect("declared");
        assert_eq!(flags["search"], 50);
    }

    #[test]
    fn bounds_and_reserved_names_are_checked() {
        for name in ["", "1bad", "bad.name", "namespace", "refresh_ms", &"x".repeat(65)] {
            assert!(add(&mut Defaults::new(), name.into(), Val::Bool(false)).is_err());
        }
        for value in [Val::Int(-1), Val::Int(101), Val::Float(0.5), Val::Null] {
            assert!(add(&mut Defaults::new(), "a".into(), value).is_err());
        }
        let mut flags = Defaults::new();
        for n in 0..MAX_FLAGS {
            add(&mut flags, format!("a{n}"), Val::Int(100)).expect("within limit");
        }
        assert!(add(&mut flags, "extra".into(), Val::Int(1)).is_err());
    }
}
