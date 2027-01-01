//! `[openapi]` of vector.toml, checked. Every refusal says what to change.

use v2_sdk::{Args, Error, Settings, Val, settings};

const PLACE: &str = "openapi";
const KEYS: [&str; 6] = ["serve", "title", "version", "description", "server", "errors"];

#[derive(Debug)]
pub struct Config {
    /// Whether `/openapi.json` and `/docs` answer.
    pub(crate) serve: bool,
    pub(crate) title: String,
    pub(crate) version: String,
    pub(crate) description: String,
    /// The public address of the app, without a `/` at the end. "" when not set.
    pub(crate) server: String,
    /// `[server] errors = "problem"`: errors are problem documents (RFC 9457).
    pub(crate) problem: bool,
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{PLACE}] {message}"))
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self {
            serve: false,
            title: "API".into(),
            version: "1.0.0".into(),
            description: String::new(),
            server: String::new(),
            problem: false,
        };
        let (mut serve, mut flavor) = (None, String::new());
        for (key, value) in pairs {
            match key.as_str() {
                "folder" => {}
                "flavor" => flavor = settings::text(PLACE, "flavor", value)?,
                "serve" => serve = Some(settings::bool(PLACE, "serve", &value)?),
                "title" => config.title = settings::text(PLACE, "title", value)?,
                "version" => config.version = settings::text(PLACE, "version", value)?,
                "description" => config.description = settings::text(PLACE, "description", value)?,
                "server" => config.server = server(value)?,
                "errors" => {
                    config.problem = match settings::text(PLACE, "errors", value)?.as_str() {
                        "problem" => true,
                        "vector" => false,
                        _ => return Err(refuse("errors must be \"vector\" or \"problem\", as [server] errors")),
                    }
                }
                other => return Err(settings::unknown(PLACE, other, &KEYS)),
            }
        }
        // An app that others reach does not show its routes unless its owner says so.
        config.serve = serve.unwrap_or(flavor == "dev");
        Ok(config)
    }
}

fn server(value: Val) -> Result<String, Error> {
    let url = settings::text(PLACE, "server", value)?;
    let web = url.starts_with("https://") || url.starts_with("http://");
    if !web || url.contains(['?', '#', ' ', '@']) {
        return Err(refuse("server must be such as \"https://api.example.com\", without query or user"));
    }
    Ok(url.trim_end_matches('/').to_owned())
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs(PLACE, args)?)
    }
}
