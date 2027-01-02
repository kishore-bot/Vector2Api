//! The `[events]` section of vector.toml.

use v2_sdk::{Args, Error, Settings, Val};

use crate::duration::{seconds, whole};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSettings {
    /// The database entry of the event tables; "" is `[db]`.
    pub database: String,
    /// The most listeners that one worker process runs at once; 0 runs none here.
    pub workers: usize,
    /// The longest pause between two looks at the table.
    pub poll_ms: u64,
    /// How long a lease lasts without being renewed, in seconds.
    pub lease: i64,
    pub retry_base: i64,
    pub retry_max: i64,
    /// Seconds that an event stays, for live readers that go on.
    pub keep: i64,
    pub keep_dead: i64,
    /// The most waiting events and deliveries of one tenant.
    pub max_waiting: i64,
    /// The most deliveries of one tenant that wait for the brokers of `forward`. Of
    /// its own, so that a broker that is down does not soon stop the app.
    pub max_forward: i64,
    /// The service of a split app that runs here.
    pub service: Option<String>,
    /// `module/name` of brokers that take every stored event; in a split app with
    /// the service behind it, see [`EventSettings::broker`].
    pub forward: Vec<String>,
    /// The `source` of the CloudEvents form.
    pub source: String,
}

impl Default for EventSettings {
    fn default() -> Self {
        Self {
            database: String::new(),
            workers: 16,
            poll_ms: 1000,
            lease: 60,
            retry_base: 1,
            retry_max: 300,
            keep: 86400,
            keep_dead: 30 * 86400,
            max_waiting: 10_000,
            max_forward: 100_000,
            service: None,
            forward: Vec::new(),
            source: "vector2".into(),
        }
    }
}

fn wrong(message: String) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn time(key: &str, value: &Val, low: f64, high: f64) -> Result<i64, Error> {
    seconds(value)
        .filter(|found| (low..=high).contains(found))
        .map(whole)
        .ok_or_else(|| wrong(format!("[events] {key} must be a time from {low} to {high} seconds, such as \"30s\"")))
}

fn number(key: &str, value: &Val, low: i64, high: i64) -> Result<i64, Error> {
    match value {
        Val::Int(found) if (low..=high).contains(found) => Ok(*found),
        _ => Err(wrong(format!("[events] {key} must be a whole number from {low} to {high}"))),
    }
}

/// Whether `name` is `module/name`, which no listener of Python can have.
pub(crate) fn module_name(name: &str) -> bool {
    let part = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
    name.len() <= 160 && name.split_once('/').is_some_and(|(module, rest)| part(module) && part(rest))
}

fn forward(value: &Val) -> Result<Vec<String>, Error> {
    let refused = || wrong("[events] forward is a list of up to 8 names such as \"kafka/out\"".into());
    let Val::List(items) = value else { return Err(refused()) };
    if items.len() > 8 {
        return Err(refused());
    }
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        let Val::Text(name) = item else { return Err(refused()) };
        if !module_name(name) {
            return Err(refused());
        }
        if names.contains(name) {
            return Err(wrong(format!("[events] forward names {name} twice; write it once")));
        }
        names.push(name.clone());
    }
    Ok(names)
}

impl EventSettings {
    /// The name of a broker in the table of deliveries. Services that share the
    /// table have one each, so that an event leaves through its own service. No
    /// name of `forward` holds an `@`.
    pub(crate) fn broker(&self, name: &str) -> String {
        self.service.as_ref().map_or_else(|| name.to_owned(), |service| format!("{name}@{service}"))
    }

    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            if value == Val::Null {
                continue;
            }
            let key = key.as_str();
            match (key, &value) {
                // The engine sets these two for every module.
                ("folder" | "flavor", _) => {}
                // And this one in a split app.
                ("service", Val::Text(name)) => made.service = Some(name.clone()),
                ("database", Val::Text(text)) => made.database = text.clone(),
                ("source", Val::Text(text)) if !text.is_empty() && !text.contains(char::is_whitespace) => {
                    made.source = text.clone();
                }
                ("workers", _) => made.workers = number(key, &value, 0, 256)? as usize,
                ("poll", _) => {
                    let seconds = seconds(&value).filter(|found| (0.05..=60.0).contains(found));
                    let seconds = seconds.ok_or_else(|| wrong("[events] poll is from 50ms to 60s".into()))?;
                    made.poll_ms = (seconds * 1000.0) as u64;
                }
                ("lease", _) => made.lease = time(key, &value, 2.0, 86400.0)?,
                ("retry_base", _) => made.retry_base = time(key, &value, 1.0, 86400.0)?,
                ("retry_max", _) => made.retry_max = time(key, &value, 1.0, 7.0 * 86400.0)?,
                ("keep", _) => made.keep = time(key, &value, 60.0, 3650.0 * 86400.0)?,
                ("keep_dead", _) => made.keep_dead = time(key, &value, 60.0, 3650.0 * 86400.0)?,
                ("max_waiting", _) => made.max_waiting = number(key, &value, 1, 1_000_000)?,
                ("max_forward", _) => made.max_forward = number(key, &value, 1, 10_000_000)?,
                ("forward", _) => made.forward = forward(&value)?,
                _ => {
                    return Err(wrong(format!(
                        "[events] does not know {key}, or it has the wrong type. The keys are database, workers, \
                         poll, lease, retry_base, retry_max, keep, keep_dead, max_waiting, max_forward, forward and source."
                    )));
                }
            }
        }
        if made.retry_max < made.retry_base {
            return Err(wrong("[events] retry_max must be at least retry_base".into()));
        }
        made.forward = made.forward.iter().map(|name| made.broker(name)).collect();
        Ok(made)
    }
}

impl Settings for EventSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(v2_sdk::settings::pairs("events", args)?)
    }
}

#[cfg(test)]
mod tests {
    use super::EventSettings;
    use v2_sdk::Val;

    fn read(key: &str, value: Val) -> Result<EventSettings, v2_sdk::Error> {
        EventSettings::from_pairs(vec![(key.into(), value)])
    }

    #[test]
    fn keys_of_the_engine_are_taken_and_others_refused() {
        assert!(read("folder", Val::Text("/app".into())).is_ok());
        assert_eq!(read("keep", Val::Text("1h".into())).expect("good").keep, 3600);
        assert!(read("forward", Val::list([Val::from("kafka/out")])).is_ok());
        assert!(read("forward", Val::list([Val::from("Orders.pay")])).is_err());
        let twice = read("forward", Val::list([Val::from("nats/out"), Val::from("nats/out")]));
        assert!(twice.err().is_some_and(|error| error.message().contains("nats/out twice")));
        assert!(read("worker", Val::Int(1)).is_err());
    }

    #[test]
    fn a_service_of_a_split_app_has_its_own_broker_deliveries() {
        let forward = ("forward".to_owned(), Val::list([Val::from("nats/out")]));
        let whole = EventSettings::from_pairs(vec![forward.clone()]).expect("good");
        assert_eq!(whole.forward, ["nats/out"]);
        let service = ("service".to_owned(), Val::from("billing"));
        let split = EventSettings::from_pairs(vec![service, forward]).expect("good");
        assert_eq!(split.forward, ["nats/out@billing"]);
    }
}
