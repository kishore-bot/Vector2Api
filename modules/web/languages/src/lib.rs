//! Immutable application messages. A request carries its language explicitly
//! so concurrent requests never share mutable locale state.

mod catalog;

use std::path::PathBuf;
use v2_sdk::{Args, Error, Host, Module, Reply, Service, Settings, Val, settings};

use catalog::Catalog;

const KEYS: &[&str] = &["fallback", "available", "keys"];

/// The application settings, before any catalog files are read.
pub struct Config {
    folder: PathBuf,
    fallback: String,
    available: Vec<String>,
    keys: Vec<String>,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self {
            folder: PathBuf::from(args.folder()?),
            fallback: "en".into(),
            available: Vec::new(),
            keys: Vec::new(),
        };
        for (name, value) in settings::pairs("languages", args)? {
            match name.as_str() {
                "folder" | "flavor" => {}
                "fallback" => config.fallback = settings::text("languages", &name, value)?,
                "available" => config.available = settings::texts("languages", &name, value)?,
                "keys" => config.keys = settings::texts("languages", &name, value)?,
                _ => return Err(settings::unknown("languages", &name, KEYS)),
            }
        }
        if !config.available.contains(&config.fallback) {
            return Err(bad("include the fallback tag in [languages] available"));
        }
        if config.keys.is_empty() {
            return Err(bad("declare the message keys in [languages] keys"));
        }
        Ok(config)
    }
}

fn bad(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

/// The catalog is shared by all handlers of one worker.
pub struct Messages(Catalog);

/// The languages module.
pub struct Languages;

impl Module for Languages {
    type Settings = Config;
    type Instance = Messages;

    const NAME: &'static str = "languages";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Messages>] = &[
        Service::now("languages.info/1", info),
        Service::now("languages.choose/1", choose),
        Service::now("languages.error/1", error),
        Service::now("languages.text/1", text),
    ];

    fn open(config: Config, _: &Host) -> Result<Messages, Error> {
        // Settings are parsed for both check and open. Only open reads files.
        Catalog::load(&config.folder, &config.fallback, &config.available, &config.keys)
            .map(Messages)
            .map_err(bad)
    }
}

v2_sdk::export_module!(Languages);

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn info(messages: &Messages, _: Args<'_>) -> Result<Reply, Error> {
    Ok(Val::list(messages.0.tags().iter().map(|tag| Val::from(tag.as_str()))).into())
}

fn choose(messages: &Messages, args: Args<'_>) -> Result<Reply, Error> {
    Ok(Val::from(messages.0.choose(args.text(0)?)).into())
}

fn error(messages: &Messages, args: Args<'_>) -> Result<Reply, Error> {
    let tag = args.text(0)?;
    let code = args.text(1)?;
    if code.len() > 128 || tag.len() > 64 {
        return Ok(Val::Null.into());
    }
    // The third value is the `{limit}` of a rule, such as `rule.min_length`.
    let limit = if args.is_null(2) { None } else { Some(args.text(2)?) };
    let values: Vec<_> = limit.map(|limit| ("limit".to_owned(), limit.to_owned())).into_iter().collect();
    // A code without an application translation keeps the original message.
    let translated = messages.0.text(tag, &format!("error.{code}"), &values);
    Ok(translated.map_or(Val::Null, Val::Text).into())
}

fn text(messages: &Messages, args: Args<'_>) -> Result<Reply, Error> {
    let tag = args.text(0)?;
    let key = args.text(1)?;
    let supplied = args.list(2)?;
    if tag.len() > 64 || key.len() > 519 || supplied.len() > 16 {
        return Err(invalid("use a short language tag and message key and at most 16 values"));
    }
    let mut values = Vec::with_capacity(supplied.len());
    for i in 0..supplied.len() {
        let pair = supplied.list(i)?;
        let name = pair.text(0)?;
        let value = pair.text(1)?;
        if pair.len() != 2 || name.len() > 64 || value.len() > 4096 {
            return Err(invalid("use names up to 64 bytes and message values up to 4096 bytes"));
        }
        values.push((name.to_owned(), value.to_owned()));
    }
    let result = messages.0.text(tag, key, &values).map_err(invalid)?;
    Ok(Val::Text(result).into())
}
