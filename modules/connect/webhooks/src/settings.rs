//! The `[webhooks]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val};

use crate::errors::invalid;

/// Seconds that the timestamp of an incoming call may differ, both ways.
pub(crate) const TOLERANCE: i64 = 300;
/// The body of an incoming call, when a sender says nothing else.
pub(crate) const MAX_BODY: usize = 1 << 20;

/// `[webhooks.NAME]` with `kind = "webhooks"`: one sender of incoming calls.
/// No `Debug`: it holds secrets.
#[derive(Clone)]
pub struct SenderSettings {
    pub(crate) name: String,
    pub(crate) secret: Option<String>,
    /// The secret before, while a new one is put in place.
    pub(crate) old_secret: Option<String>,
    /// "" for none.
    pub(crate) tenant: String,
    pub(crate) tolerance: i64,
    pub(crate) max_bytes: usize,
}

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
    /// For the command that a message names.
    pub(crate) flavor: String,
    pub(crate) senders: Vec<SenderSettings>,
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
            flavor: "dev".into(),
            senders: Vec::new(),
        }
    }
}

fn number(key: &str, value: &Val, low: i64, high: i64) -> Result<i64, Error> {
    match value {
        Val::Int(found) if (low..=high).contains(found) => Ok(*found),
        _ => Err(invalid(format!("set [webhooks] {key} to a whole number from {low} to {high}"))),
    }
}

fn pairs(value: Val) -> Option<Vec<(String, Val)>> {
    let Val::List(items) = value else { return None };
    let pair = |item: Val| {
        let Val::List(pair) = item else { return None };
        match <[Val; 2]>::try_from(pair) {
            Ok([Val::Text(key), value]) => Some((key, value)),
            _ => None,
        }
    };
    items.into_iter().map(pair).collect()
}

fn sender(name: String, given: Vec<(String, Val)>) -> Result<SenderSettings, Error> {
    let mut made = SenderSettings {
        name,
        secret: None,
        old_secret: None,
        tenant: String::new(),
        tolerance: TOLERANCE,
        max_bytes: MAX_BODY,
    };
    let place = format!("webhooks.{}", made.name);
    for (key, value) in given {
        let number = |low: i64, high: i64| match value {
            Val::Int(found) if (low..=high).contains(&found) => Ok(found),
            _ => Err(invalid(format!("set [{place}] {key} to a whole number from {low} to {high}"))),
        };
        match (key.as_str(), &value) {
            ("kind", _) => {}
            ("secret", Val::Text(text)) => made.secret = Some(text.clone()),
            ("old_secret", Val::Text(text)) => made.old_secret = Some(text.clone()),
            ("tenant", Val::Text(text)) if !text.is_empty() && text.len() <= 255 => made.tenant = text.clone(),
            ("tolerance", _) => made.tolerance = number(1, 3600)?,
            ("max_bytes", _) => made.max_bytes = number(1024, 25 * 1024 * 1024)? as usize,
            _ => {
                return Err(invalid(format!(
                    "remove {key} from [{place}] or give it the right type. The keys are tenant, tolerance and \
                     max_bytes; secret and old_secret are set with `vector2 secrets set`"
                )));
            }
        }
    }
    Ok(made)
}

fn unknown(key: &str) -> Error {
    invalid(format!(
        "remove {key} from [webhooks] or give it the right type. The keys are database, timeout, workers, \
         per_endpoint, pause_after, pause, keep_days and max_endpoints; a sender is [webhooks.NAME] with \
         kind = \"webhooks\""
    ))
}

impl HookSettings {
    pub(crate) fn sender(&self, name: &str) -> Option<&SenderSettings> {
        self.senders.iter().find(|one| one.name == name)
    }

    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        // The engine also sends each [webhooks.NAME] as the key NAME of the section.
        let mut others = Vec::new();
        for (key, value) in pairs {
            let key = key.as_str();
            match (key, &value) {
                (_, Val::Null) | ("folder", _) => {}
                ("flavor", Val::Text(text)) => made.flavor = text.clone(),
                ("entries", _) => {
                    let wrong = || invalid("make each [webhooks.NAME] a table of keys and values");
                    for (name, given) in self::pairs(value).ok_or_else(wrong)? {
                        made.senders.push(sender(name, self::pairs(given).ok_or_else(wrong)?)?);
                    }
                }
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
                (_, Val::Text(_)) => others.push(key.to_owned()),
                _ => return Err(unknown(key)),
            }
        }
        if let Some(key) = others.iter().find(|key| made.sender(key).is_none()) {
            return Err(unknown(key));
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
