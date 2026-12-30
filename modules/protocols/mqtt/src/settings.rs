//! The `[mqtt]` section: the settings of all brokers, those of MQTT alone, and
//! one `[mqtt.NAME]` with `kind = "mqtt"` for each sender class.

use v2_brokers::{Config, Driver};
use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::{Mqtt, identity, topics};

/// A shorter secret could be guessed.
const MIN_SECRET: usize = 32;

/// One sender of signed messages. No `Debug`: it holds secrets.
pub(crate) struct SenderSettings {
    pub(crate) name: String,
    pub(crate) secret: Option<String>,
    /// The secret before, while a new one is put in place.
    pub(crate) old_secret: Option<String>,
    pub(crate) tenant: Option<String>,
    /// Topic filter to tenant, for a sender that speaks for several.
    pub(crate) tenants: Vec<(String, String)>,
    /// Seconds that the signed time may differ; without it, [`TOLERANCE`].
    pub(crate) tolerance: Option<i64>,
}

pub struct MqttSettings {
    pub(crate) config: Config,
    pub(crate) senders: Vec<SenderSettings>,
    /// Methods that run at once in one process.
    pub(crate) workers: usize,
    /// Tries of a method after the first one.
    pub(crate) retries: i64,
    /// For the command that a message names.
    pub(crate) flavor: String,
}

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

pub(crate) fn check(config: &Config) -> Result<(), Error> {
    if let Some(wrong) = topics::wrong_map(&config.tenants) {
        return Err(config.wrong(&wrong));
    }
    if let Some(filter) = config.receive.iter().find(|filter| !topics::valid_filter(filter)) {
        return Err(config.wrong(&format!("receive has {filter}, which is no topic filter")));
    }
    if config.send.contains(['+', '#']) {
        return Err(config.wrong("send is a topic name, without + and #"));
    }
    let plain = |text: &str| !text.is_empty() && text.len() <= 100 && !text.contains(['/', '+', '#', ' ', '\0']);
    for key in ["client_id", "group"] {
        if !plain(config.extra(key, "vector2")) {
            return Err(config.wrong(&format!("{key} is a name of up to 100 bytes without /, +, # and spaces")));
        }
    }
    let expiry = config.extra("session_expiry", "86400").parse::<u32>();
    if !expiry.is_ok_and(|seconds| (60..=604_800).contains(&seconds)) {
        return Err(config.wrong("session_expiry is 60 to 604800 seconds in quotes, such as \"86400\""));
    }
    Ok(())
}

fn number(place: &str, key: &str, value: &Val, low: i64, high: i64) -> Result<i64, Error> {
    match value {
        Val::Int(found) if (low..=high).contains(found) => Ok(*found),
        _ => Err(refused(format!("set [{place}] {key} to a whole number from {low} to {high}"))),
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
        tenant: None,
        tenants: Vec::new(),
        tolerance: None,
    };
    let place = format!("mqtt.{}", made.name);
    let long = |text: &str| text.len() >= MIN_SECRET;
    for (key, value) in given {
        match (key.as_str(), &value) {
            ("kind", _) => {}
            ("secret", Val::Text(text)) if long(text) => made.secret = Some(text.clone()),
            ("old_secret", Val::Text(text)) if long(text) => made.old_secret = Some(text.clone()),
            ("secret" | "old_secret", _) => {
                return Err(refused(format!("[{place}] {key} needs at least {MIN_SECRET} characters")));
            }
            ("tenant", Val::Text(text)) if text.len() <= 255 => made.tenant = Some(text.clone()),
            ("tenants", Val::List(items)) => {
                for item in items {
                    let entry = match item {
                        Val::Text(text) => text.split_once('='),
                        _ => None,
                    };
                    let Some((filter, tenant)) = entry.filter(|(_, tenant)| tenant.trim().len() <= 255) else {
                        return Err(refused(format!("[{place}] tenants is a list such as [\"meters/acme/#=acme\"]")));
                    };
                    made.tenants.push((filter.trim().to_owned(), tenant.trim().to_owned()));
                }
            }
            ("tolerance", _) => made.tolerance = Some(number(&place, "tolerance", &value, 1, 365 * 86_400)?),
            _ => {
                return Err(refused(format!(
                    "remove {key} from [{place}] or give it the right type. The keys are tenant, tenants and \
                     tolerance; secret and old_secret are set with `vector2 secrets set`"
                )));
            }
        }
    }
    if made.tenant.is_some() && !made.tenants.is_empty() {
        return Err(refused(format!("[{place}] has tenant and tenants. Keep one")));
    }
    if let Some(wrong) = topics::wrong_map(&made.tenants) {
        return Err(refused(format!("[{place}] {wrong}")));
    }
    Ok(made)
}

impl MqttSettings {
    pub(crate) fn sender(&self, name: &str) -> Option<&SenderSettings> {
        self.senders.iter().find(|one| one.name == name)
    }

    pub(crate) fn from_pairs(given: Vec<(String, Val)>) -> Result<Self, Error> {
        let (mut senders, mut rest) = (Vec::new(), Vec::new());
        let (mut workers, mut retries, mut flavor) = (8, 5, String::from("dev"));
        let (mut folder, mut client) = (String::new(), false);
        for (key, value) in given {
            match (key.as_str(), &value) {
                ("workers", _) => workers = number("mqtt", "workers", &value, 1, 128)? as usize,
                ("retries", _) => retries = number("mqtt", "retries", &value, 0, 20)?,
                ("entries", _) => {
                    let wrong = || refused("make each [mqtt.NAME] a table of keys and values");
                    for (name, given) in pairs(value).ok_or_else(wrong)? {
                        senders.push(sender(name, pairs(given).ok_or_else(wrong)?)?);
                    }
                }
                _ => {
                    if let ("flavor", Val::Text(text)) = (key.as_str(), &value) {
                        flavor.clone_from(text);
                    }
                    if let ("folder", Val::Text(text)) = (key.as_str(), &value) {
                        folder.clone_from(text);
                    }
                    client |= key == "client_id";
                    rest.push((key, value));
                }
            }
        }
        // The engine also sends each [mqtt.NAME] as the key NAME of the section.
        rest.retain(|(key, _)| !senders.iter().any(|one: &SenderSettings| one.name == *key));
        if !client {
            rest.push(("client_id".into(), Val::Text(identity::default_base(&folder))));
        }
        let config = Config::from_pairs(Mqtt::NAME, Mqtt::KEYS, rest)?;
        Mqtt::check(&config)?;
        config.own_name("group", !(config.receive.is_empty() && senders.is_empty()))?;
        Ok(Self { config, senders, workers, retries, flavor })
    }
}

impl Settings for MqttSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs(Mqtt::NAME, args)?)
    }
}
