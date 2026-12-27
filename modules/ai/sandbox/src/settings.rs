//! `[sandbox]` of vector.toml, checked. Every refusal says what to change.

use std::path::PathBuf;

use v2_sdk::{Args, Error, Settings, Val};

use crate::outcome::Limits;

#[derive(Debug)]
pub struct SandboxSettings {
    /// The folder of the app, which the code must not see.
    pub(crate) folder: PathBuf,
    /// The interpreter; `None` is the one of the server.
    pub(crate) python: Option<PathBuf>,
    /// The permission that a user needs to let an agent run code.
    pub(crate) permission: Option<String>,
    pub(crate) limits: Limits,
    /// Runs at the same time.
    pub(crate) runs: usize,
}

impl Default for SandboxSettings {
    fn default() -> Self {
        Self {
            folder: PathBuf::new(),
            python: None,
            permission: None,
            limits: Limits { seconds: 5, memory_mb: 256, output: 64 * 1024 },
            runs: 4,
        }
    }
}

fn wrong(message: String) -> Error {
    Error::refused("E_INVALID", message)
}

fn number(key: &str, value: &Val, min: u64, max: u64) -> Result<u64, Error> {
    let found = match value {
        Val::Int(number) => u64::try_from(*number).ok(),
        _ => None,
    };
    found
        .filter(|number| (min..=max).contains(number))
        .ok_or_else(|| wrong(format!("[sandbox] {key} must be a whole number from {min} to {max}")))
}

fn text(key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.is_empty() && text.len() <= 1024 => Ok(text),
        _ => Err(wrong(format!("[sandbox] {key} must be a text of 1 to 1024 bytes"))),
    }
}

impl SandboxSettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            if value == Val::Null {
                continue;
            }
            match key.as_str() {
                // The engine sets these two for every module.
                "folder" => made.folder = PathBuf::from(text("folder", value)?),
                "flavor" => {}
                "python" => made.python = Some(PathBuf::from(text("python", value)?)),
                "permission" => made.permission = Some(text("permission", value)?),
                "seconds" => made.limits.seconds = number("seconds", &value, 1, 30)?,
                "memory_mb" => made.limits.memory_mb = number("memory_mb", &value, 32, 1024)?,
                "output_bytes" => {
                    made.limits.output = number("output_bytes", &value, 1, 1 << 20)? as usize;
                }
                "runs" => made.runs = number("runs", &value, 1, 64)? as usize,
                other => {
                    return Err(wrong(format!(
                        "[sandbox] does not know {other}. The keys are python, permission, seconds, memory_mb, \
                         output_bytes and runs."
                    )));
                }
            }
        }
        Ok(made)
    }
}

impl Settings for SandboxSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let odd = || wrong("[sandbox] must be a table of keys and values".to_owned());
        let Val::List(items) = args.to_val() else { return Err(odd()) };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let pair = match item {
                Val::List(pair) => <[Val; 2]>::try_from(pair).ok(),
                _ => None,
            };
            match pair {
                Some([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(odd()),
            }
        }
        Self::from_pairs(pairs)
    }
}
