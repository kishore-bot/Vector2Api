//! The `[webhooks]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val};

use crate::errors::invalid;

#[derive(Clone)]
pub struct HookSettings {
    /// The database entry of the tables; "" is `[db]`. The same as of `[jobs]`.
    pub(crate) database: String,
    /// The key that seals stored secrets, and an older one that still opens.
    pub(crate) data: String,
    pub(crate) previous_data: String,
    /// Seconds for one delivery.
    pub(crate) timeout: u64,
    /// Deliveries at once in one process, and of them to one endpoint.
    pub(crate) workers: usize,
    pub(crate) per_endpoint: usize,
    /// Failures in a row that pause an endpoint, and the pause in seconds.
    pub(crate) pause_after: i64,
    pub(crate) pause: i64,
    /// Days that finished deliveries and received messages stay.
    pub(crate) keep_days: i64,
    /// Endpoints of one tenant.
    pub(crate) max_endpoints: i64,
}

impl Default for HookSettings {
    fn default() -> Self {
        Self {
            database: String::new(),
            data: String::new(),
            previous_data: String::new(),
            timeout: 10,
            workers: 16,
            per_endpoint: 2,
            pause_after: 10,
            pause: 3600,
            keep_days: 30,
            max_endpoints: 20,
        }
    }
}

fn number(key: &str, value: &Val, low: i64, high: i64) -> Result<i64, Error> {
    match value {
        Val::Int(found) if (low..=high).contains(found) => Ok(*found),
        _ => Err(invalid(format!("set [webhooks] {key} to a whole number from {low} to {high}"))),
    }
}

impl HookSettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            let key = key.as_str();
            match (key, &value) {
                (_, Val::Null) | ("folder" | "flavor", _) => {}
                ("database", Val::Text(text)) => made.database = text.clone(),
                ("data", Val::Text(text)) => made.data = text.clone(),
                ("previous_data", Val::Text(text)) => made.previous_data = text.clone(),
                ("timeout", _) => made.timeout = number(key, &value, 1, 30)? as u64,
                ("workers", _) => made.workers = number(key, &value, 1, 128)? as usize,
                ("per_endpoint", _) => made.per_endpoint = number(key, &value, 1, 16)? as usize,
                ("pause_after", _) => made.pause_after = number(key, &value, 1, 1000)?,
                ("pause", _) => made.pause = number(key, &value, 60, 86400)?,
                // More than the seven days a delivery may take.
                ("keep_days", _) => made.keep_days = number(key, &value, 8, 3650)?,
                ("max_endpoints", _) => made.max_endpoints = number(key, &value, 1, 100)?,
                _ => {
                    return Err(invalid(format!(
                        "remove {key} from [webhooks] or give it the right type. The keys are database, timeout, \
                         workers, per_endpoint, pause_after, pause, keep_days and max_endpoints"
                    )));
                }
            }
        }
        Ok(made)
    }
}

impl Settings for HookSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let wrong = || invalid("make [webhooks] a table of keys and values");
        let Val::List(items) = args.to_val() else { return Err(wrong()) };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let Val::List(pair) = item else { return Err(wrong()) };
            match <[Val; 2]>::try_from(pair) {
                Ok([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(wrong()),
            }
        }
        Self::from_pairs(pairs)
    }
}
