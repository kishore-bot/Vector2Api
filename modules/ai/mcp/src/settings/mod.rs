//! `[mcp]` of vector.toml, checked. Every refusal says what to change.

mod check;

pub(crate) use check::web_url;

use v2_sdk::{Args, Error, Settings, Val};

/// The most tools that one app may offer.
pub(crate) const MAX_TOOLS: usize = 128;
const MAX_ORIGINS: usize = 16;
const MAX_SERVERS: usize = 8;
const DEFAULT_ANSWER: i64 = 256 * 1024;
const ANSWER_LIMITS: std::ops::RangeInclusive<i64> = 1024..=4 * 1024 * 1024;

/// The path of the endpoint. It is written in module.toml.
pub(crate) const PATH: &str = "/mcp";

/// The checked settings.
#[derive(Debug)]
pub struct Config {
    /// Routes that only read, by `Unit.method`.
    pub(crate) tools: Vec<String>,
    /// Routes that change something.
    pub(crate) writes: Vec<String>,
    /// Origins of web pages that may call, in lowercase.
    pub(crate) origins: Vec<String>,
    /// The permission that every caller of the endpoint needs.
    pub(crate) permission: Option<String>,
    /// The public URL of the endpoint.
    pub(crate) resource: Option<String>,
    pub(crate) servers: Vec<String>,
    /// The most bytes of a route's answer that go to the agent.
    pub(crate) max_answer: usize,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let Val::List(items) = args.to_val() else {
            return Err(refuse("the settings of [mcp] must be a list of pairs"));
        };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Val::List(pair) => {
                    let mut pair = pair.into_iter();
                    match (pair.next(), pair.next()) {
                        (Some(Val::Text(key)), Some(value)) => pairs.push((key, value)),
                        _ => return Err(refuse("each setting must be a [key, value] pair")),
                    }
                }
                _ => return Err(refuse("each setting must be a [key, value] pair")),
            }
        }
        Self::from_pairs(pairs)
    }
}

impl Config {
    /// Checks the pairs of the section.
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self {
            tools: Vec::new(),
            writes: Vec::new(),
            origins: Vec::new(),
            permission: None,
            resource: None,
            servers: Vec::new(),
            max_answer: DEFAULT_ANSWER as usize,
        };
        for (key, value) in pairs {
            match key.as_str() {
                // The engine adds these two to every section.
                "folder" | "flavor" => {}
                "path" => {
                    if value != Val::from(PATH) {
                        return Err(refuse(
                            "[mcp] path cannot be changed yet: the endpoint is /mcp. Remove path.",
                        ));
                    }
                }
                "tools" => config.tools = list("tools", &value)?,
                "writes" => config.writes = list("writes", &value)?,
                "origins" => config.origins = list("origins", &value)?,
                "authorization_servers" => config.servers = list("authorization_servers", &value)?,
                "permission" => config.permission = Some(text("permission", value)?),
                "resource" => config.resource = Some(text("resource", value)?),
                "max_answer" => config.max_answer = max_answer(&value)?,
                other => {
                    return Err(refuse(format!(
                        "[mcp] has {other}, which is not a setting. Use tools, writes, origins, permission, \
                         resource, authorization_servers or max_answer."
                    )));
                }
            }
        }
        check::all(&mut config).map_err(refuse)?;
        Ok(config)
    }
}

fn refuse(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

/// A TOML array of texts. The engine sends an array as its TOML text.
fn list(key: &str, value: &Val) -> Result<Vec<String>, Error> {
    let wrong = || refuse(format!("[mcp] {key} must be a list of texts, such as {key} = [\"...\"]"));
    let Val::Text(raw) = value else {
        return Err(wrong());
    };
    let table: toml::Table = format!("v = {raw}").parse().map_err(|_| wrong())?;
    let items = table.get("v").and_then(toml::Value::as_array).ok_or_else(wrong)?;
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned).ok_or_else(wrong))
        .collect()
}

fn text(key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.is_empty() => Ok(text),
        _ => Err(refuse(format!("[mcp] {key} must be a text"))),
    }
}

fn max_answer(value: &Val) -> Result<usize, Error> {
    match value {
        Val::Int(bytes) if ANSWER_LIMITS.contains(bytes) => Ok(*bytes as usize),
        _ => Err(refuse(format!(
            "[mcp] max_answer must be a number of bytes from {} to {}",
            ANSWER_LIMITS.start(),
            ANSWER_LIMITS.end()
        ))),
    }
}
