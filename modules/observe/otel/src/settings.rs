//! `[otel]` of vector.toml, checked. Every refusal says what to change.

use std::path::PathBuf;
use std::time::Duration;

use v2_client::{Options, Request};
use v2_sdk::abi::Value;
use v2_sdk::{Args, Error, Settings};

pub struct Config {
    /// Without a last `/`.
    pub(crate) endpoint: String,
    /// Names and values for every request; the values are secrets.
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) every: Duration,
    pub(crate) queue: usize,
    pub(crate) batch: usize,
    pub(crate) timeout: Duration,
    pub(crate) traces: bool,
    pub(crate) metrics: bool,
    pub(crate) ca_file: Option<PathBuf>,
    /// `deployment.environment.name`.
    pub(crate) flavor: String,
}

/// The keys of `[otel]`, and those the engine adds.
const KEYS: [&str; 11] =
    ["endpoint", "headers", "every_s", "queue", "batch", "timeout_s", "traces", "metrics", "ca_file", "folder", "flavor"];

pub(crate) fn known(key: &str) -> bool {
    KEYS.contains(&key)
}

fn refuse(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message.into())
}

/// `name=value,name2=value2`, the form of `OTEL_EXPORTER_OTLP_HEADERS`. A message
/// never shows a value.
pub(crate) fn headers(text: &str) -> Result<Vec<(String, String)>, Error> {
    let mut found = Vec::new();
    let mut check = Request::post("https://localhost/");
    for pair in text.split(',').filter(|pair| !pair.trim().is_empty()) {
        let form = "[otel] headers must be name=value, separated by commas";
        let (name, value) = pair.split_once('=').ok_or_else(|| refuse(form))?;
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_owned());
        check = check.header(&name, &value).map_err(|_| refuse(format!("[otel] headers: {name} cannot be sent")))?;
        found.push((name, value));
    }
    Ok(found)
}

/// HTTPS, or HTTP to this computer; no user, query or fragment.
pub(crate) fn endpoint(text: &str) -> Result<String, Error> {
    let trimmed = text.trim_end_matches('/');
    let rest = trimmed.strip_prefix("https://").or_else(|| {
        let rest = trimmed.strip_prefix("http://")?;
        let host = match rest.strip_prefix("[::1]") {
            // What follows the bracket must not be more of a name.
            Some(after) if after.is_empty() || after.starts_with(['/', ':']) => "localhost",
            _ => rest.split(['/', ':']).next().unwrap_or(""),
        };
        let local = host == "localhost" || host == "127.0.0.1";
        local.then_some(rest)
    });
    let plain = rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(['@', '?', '#', ' ']));
    if !plain {
        return Err(refuse(
            "[otel] endpoint must be an https URL of the collector, such as https://collector:4318 \
             (http only to this computer), without user, query or fragment",
        ));
    }
    Ok(trimmed.to_owned())
}

impl Config {
    pub(crate) fn client(&self) -> Options {
        Options {
            connect: self.timeout.min(Duration::from_secs(5)),
            first_byte: self.timeout,
            total: self.timeout,
            max_per_host: 2,
            max_idle_per_host: 2,
            ca_file: self.ca_file.clone(),
            ..Options::default()
        }
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        for at in 0..args.len() {
            let key = args.list(at)?.text(0)?;
            if !known(key) {
                return Err(refuse(format!("[otel] has {key}, which is not a setting. Use {}", KEYS[..9].join(", "))));
            }
        }
        let number = |key: &str, default: i64, low: i64, high: i64| match args.pair(key) {
            None => Ok(default),
            Some(Value::Int(found)) if (low..=high).contains(&found) => Ok(found),
            Some(_) => Err(refuse(format!("[otel] {key} must be a whole number from {low} to {high}"))),
        };
        let flag = |key: &str| match args.pair(key) {
            None => Ok(true),
            Some(Value::Bool(found)) => Ok(found),
            Some(_) => Err(refuse(format!("[otel] {key} must be true or false"))),
        };
        let text = |key: &str| match args.pair(key) {
            None => Ok(None),
            Some(Value::Text(found)) => Ok(Some(found)),
            Some(_) => Err(refuse(format!("[otel] {key} must be a text"))),
        };
        let Some(address) = text("endpoint")? else {
            return Err(refuse("[otel] needs endpoint, the URL of the collector, such as https://collector:4318"));
        };
        let queue = number("queue", 4096, 1, 65_536)? as usize;
        let folder = PathBuf::from(args.folder()?);
        Ok(Self {
            endpoint: endpoint(address)?,
            headers: headers(text("headers")?.unwrap_or(""))?,
            every: Duration::from_secs(number("every_s", 5, 1, 300)? as u64),
            queue,
            batch: (number("batch", 512, 1, 8192)? as usize).min(queue),
            timeout: Duration::from_secs(number("timeout_s", 10, 1, 120)? as u64),
            traces: flag("traces")?,
            metrics: flag("metrics")?,
            ca_file: text("ca_file")?.map(|file| folder.join(file)),
            flavor: args.flavor()?.to_owned(),
        })
    }
}
