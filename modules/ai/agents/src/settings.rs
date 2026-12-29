//! `[agents]` of vector.toml, checked. Every refusal says what to change.

use v2_sdk::{Args, Error, Settings, Val};

use crate::errors::invalid;
use crate::memory::{Limits, MOST_DAYS};

#[derive(Debug)]
pub struct AgentsSettings {
    /// The folder of the app, which the engine sets.
    pub(crate) folder: String,
    /// The database entry of the stored runs (`""` is `[db]`).
    pub(crate) database: String,
    /// Who else than the user of a run may approve it. Empty: nobody.
    pub(crate) approve: String,
    pub(crate) approval_minutes: i64,
    /// Tokens of one user and of one tenant in a day (UTC).
    pub(crate) user_tokens: i64,
    pub(crate) tenant_tokens: i64,
    /// Model calls of one user in a day. A tenant has ten times as many.
    pub(crate) user_calls: i64,
    /// The most bytes of one tool result that the model sees.
    pub(crate) max_result: usize,
    /// How long a stored run stays after its last change, in seconds.
    pub(crate) keep: i64,
    /// The most notes of one user, and how long a note lives without `days`.
    pub(crate) memory_notes: i64,
    pub(crate) memory_days: i64,
    /// The `[ai]` profile whose embedding model makes the vectors of the notes.
    pub(crate) memory_profile: String,
}

const DAY: i64 = 86_400;

/// A time from 1 hour to 10 years: seconds, or a text such as "12h" or "30d".
fn keep(value: &Val) -> Result<i64, Error> {
    let seconds = match value {
        Val::Int(seconds) => Some(*seconds),
        Val::Text(text) => {
            let text = text.trim();
            let at = text.find(|one: char| !one.is_ascii_digit()).unwrap_or(text.len());
            let (number, unit) = text.split_at(at);
            let factor = match unit {
                "" | "s" => Some(1),
                "m" => Some(60),
                "h" => Some(3600),
                "d" => Some(DAY),
                _ => None,
            };
            factor.and_then(|factor| number.parse::<i64>().ok()?.checked_mul(factor))
        }
        _ => None,
    };
    seconds.filter(|seconds| (3600..=3650 * DAY).contains(seconds)).ok_or_else(|| {
        invalid("[agents] keep must be a time from \"1h\" to \"3650d\", such as \"30d\"")
    })
}

fn number(key: &str, value: &Val, min: i64, max: i64) -> Result<i64, Error> {
    match value {
        Val::Int(number) if (min..=max).contains(number) => Ok(*number),
        _ => Err(invalid(format!("[agents] {key} must be a whole number from {min} to {max}"))),
    }
}

fn text(key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.is_empty() && text.len() <= 256 => Ok(text),
        _ => Err(invalid(format!("[agents] {key} must be a text of 1 to 256 bytes"))),
    }
}

impl Default for AgentsSettings {
    fn default() -> Self {
        Self {
            folder: String::new(),
            database: String::new(),
            approve: String::new(),
            approval_minutes: 10,
            user_tokens: 200_000,
            tenant_tokens: 2_000_000,
            user_calls: 500,
            max_result: 8 * 1024,
            keep: 30 * DAY,
            memory_notes: 1000,
            memory_days: 90,
            memory_profile: String::new(),
        }
    }
}

impl AgentsSettings {
    pub(crate) fn memory(&self) -> Limits {
        Limits { notes: self.memory_notes, days: self.memory_days }
    }

    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            if value == Val::Null {
                continue;
            }
            match key.as_str() {
                // The engine sets these two for every module.
                "folder" | "flavor" => {
                    if key == "folder"
                        && let Val::Text(folder) = value
                    {
                        made.folder = folder;
                    }
                }
                "keep" => made.keep = keep(&value)?,
                "memory_notes" => made.memory_notes = number("memory_notes", &value, 1, 1000)?,
                "memory_days" => made.memory_days = number("memory_days", &value, 1, MOST_DAYS)?,
                "memory_profile" => made.memory_profile = text("memory_profile", value)?,
                "database" => made.database = text("database", value)?,
                "approve" => made.approve = text("approve", value)?,
                "approval_minutes" => made.approval_minutes = number("approval_minutes", &value, 1, 1440)?,
                "user_tokens" => made.user_tokens = number("user_tokens", &value, 1000, 1_000_000_000)?,
                "tenant_tokens" => made.tenant_tokens = number("tenant_tokens", &value, 1000, 100_000_000_000)?,
                "user_calls" => made.user_calls = number("user_calls", &value, 1, 1_000_000)?,
                "max_result" => {
                    made.max_result = usize::try_from(number("max_result", &value, 256, 32 * 1024)?).unwrap_or(256);
                }
                other => {
                    return Err(invalid(format!(
                        "[agents] does not know {other}. The keys are database, approve, approval_minutes, \
                         user_tokens, tenant_tokens, user_calls, max_result, keep, memory_notes, memory_days and memory_profile."
                    )));
                }
            }
        }
        Ok(made)
    }
}

impl Settings for AgentsSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let wrong = || invalid("[agents] must be a table of keys and values");
        let Val::List(items) = args.to_val() else { return Err(wrong()) };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let pair = match item {
                Val::List(pair) => <[Val; 2]>::try_from(pair).ok(),
                _ => None,
            };
            match pair {
                Some([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(wrong()),
            }
        }
        Self::from_pairs(pairs)
    }
}
