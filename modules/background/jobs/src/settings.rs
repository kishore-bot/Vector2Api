//! The `[jobs]` section of vector.toml.

use v2_sdk::{Args, Error, Settings, Val};

use crate::duration::{seconds, whole};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSettings {
    /// The database entry of the job tables; "" is `[db]`.
    pub database: String,
    /// The most jobs that one worker process runs at once; 0 runs none here.
    pub workers: usize,
    /// The longest pause between two looks at the table.
    pub poll_ms: u64,
    /// How long a lease lasts without being renewed, in seconds.
    pub lease: i64,
    pub retry_base: i64,
    pub retry_max: i64,
    /// Seconds that a finished job stays.
    pub keep: i64,
    pub keep_dead: i64,
    /// The most bytes of the input of one job.
    pub max_input: usize,
    /// The most waiting jobs of one tenant.
    pub max_waiting: i64,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            database: String::new(),
            workers: 8,
            poll_ms: 1000,
            lease: 60,
            retry_base: 1,
            retry_max: 300,
            keep: 7 * 86400,
            keep_dead: 30 * 86400,
            max_input: 64 * 1024,
            max_waiting: 10_000,
        }
    }
}

fn wrong(message: String) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// A time of the settings, from `low` to `high` seconds.
fn time(key: &str, value: &Val, low: f64, high: f64) -> Result<f64, Error> {
    seconds(value)
        .filter(|found| (low..=high).contains(found))
        .ok_or_else(|| wrong(format!("[jobs] {key} must be a time from {low} to {high} seconds, such as \"30s\"")))
}

fn number(key: &str, value: &Val, low: i64, high: i64) -> Result<i64, Error> {
    match value {
        Val::Int(found) if (low..=high).contains(found) => Ok(*found),
        _ => Err(wrong(format!("[jobs] {key} must be a whole number from {low} to {high}"))),
    }
}

impl JobSettings {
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
                ("database", Val::Text(text)) => made.database = text.clone(),
                ("workers", _) => made.workers = number(key, &value, 0, 256)? as usize,
                ("poll", _) => made.poll_ms = (time(key, &value, 0.05, 60.0)? * 1000.0) as u64,
                ("lease", _) => made.lease = whole(time(key, &value, 2.0, 86400.0)?),
                ("retry_base", _) => made.retry_base = whole(time(key, &value, 1.0, 86400.0)?),
                ("retry_max", _) => made.retry_max = whole(time(key, &value, 1.0, 7.0 * 86400.0)?),
                ("keep", _) => made.keep = whole(time(key, &value, 60.0, 3650.0 * 86400.0)?),
                ("keep_dead", _) => made.keep_dead = whole(time(key, &value, 60.0, 3650.0 * 86400.0)?),
                ("max_input", _) => made.max_input = number(key, &value, 1, 4 * 1024 * 1024)? as usize,
                ("max_waiting", _) => made.max_waiting = number(key, &value, 1, 1_000_000)?,
                _ => {
                    return Err(wrong(format!(
                        "[jobs] does not know {key}, or it has the wrong type. The keys are database, workers, \
                         poll, lease, retry_base, retry_max, keep, keep_dead, max_input and max_waiting."
                    )));
                }
            }
        }
        if made.retry_max < made.retry_base {
            return Err(wrong("[jobs] retry_max must be at least retry_base".into()));
        }
        Ok(made)
    }
}

impl Settings for JobSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let Val::List(items) = args.to_val() else {
            return Err(wrong("[jobs] must be a table".into()));
        };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let pair = match item {
                Val::List(pair) => <[Val; 2]>::try_from(pair).ok(),
                _ => None,
            };
            match pair {
                Some([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(wrong("[jobs] must be a table of keys and values".into())),
            }
        }
        Self::from_pairs(pairs)
    }
}

#[cfg(test)]
mod tests {
    use super::JobSettings;
    use v2_sdk::Val;

    fn read(key: &str, value: Val) -> Result<JobSettings, v2_sdk::Error> {
        JobSettings::from_pairs(vec![(key.into(), value)])
    }

    #[test]
    fn keys_of_the_engine_are_taken_and_others_refused() {
        assert!(read("folder", Val::Text("/app".into())).is_ok());
        assert_eq!(read("keep", Val::Text("1h".into())).expect("good").keep, 3600);
        assert_eq!(read("workers", Val::Int(0)).expect("good").workers, 0);
        assert!(read("worker", Val::Int(1)).is_err());
        assert!(read("lease", Val::Int(0)).is_err());
    }
}
