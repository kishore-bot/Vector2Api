//! `[advisor]`: which AI `vector2 advise` may ask. Only that program reads the key;
//! the start of an app reads the words so that a wrong one is found.

use toml::{Table, Value};
use v2_core::{StartupError, refuse};

use crate::file::{Config, FILE};
use crate::vault::secret_name;

pub const SECTION: &str = "advisor";
/// The words that speak to a model. `openai` is any server that speaks that form.
pub const PROVIDERS: [&str; 3] = ["openai", "anthropic", "gemini"];
const KEYS: [&str; 9] = [
    "provider", "model", "base_url", "key", "day_limit", "files", "max_answer", "timeout", "effort",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisorSettings {
    pub provider: String,
    pub model: String,
    /// Without a last `/`.
    pub base_url: String,
    /// The name of the secret in the vault. None: a server on this computer needs none.
    pub key: Option<String>,
    /// Tokens of one day, asked and answered.
    pub day_limit: u64,
    /// Globs of the source files that may be sent.
    pub files: Vec<String>,
    /// The most tokens of one answer.
    pub max_answer: u64,
    /// Seconds for one request.
    pub timeout: u64,
    /// How hard a reasoning model thinks, sent only when set.
    pub effort: Option<String>,
}

/// Whether a host is this computer, where plain HTTP may go.
pub fn loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The host of an address, when the address may be used.
fn host(url: &str) -> Result<&str, &'static str> {
    let (secure, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (_, Some(rest)) => (false, rest),
        _ => return Err("starts with https:// (or http:// for a server on this computer)"),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') || rest.contains(['?', '#']) || url.contains(char::is_whitespace) {
        return Err("is a plain address: no user, password, ? or #");
    }
    let host = match authority.strip_prefix('[') {
        Some(tail) => tail.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    if host.is_empty() {
        return Err("names a host");
    }
    if !secure && !loopback(host) {
        return Err("uses https://. Plain http goes only to this computer (127.0.0.1, ::1, localhost)");
    }
    Ok(host)
}

/// No message holds a value of the section: one of them may be a key that was
/// written in the open.
fn parse(table: &Table) -> Result<AdvisorSettings, StartupError> {
    let here = format!("{FILE} [{SECTION}]");
    if let Some(unknown) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
        if ["api_key", "apikey", "token", "secret", "password"].contains(&unknown.as_str()) {
            refuse!(
                "{here}: {unknown} must not be written here. Remove it, store it with \
                 `vector2 secrets set advisor.key`, and write key = \"advisor.key\""
            );
        }
        refuse!("{here}: {unknown} is unknown. Use {}", KEYS.join(", "));
    }
    let text = |key: &str| match table.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() && text.len() <= 512 => Ok(Some(text.clone())),
        Some(_) => Err(StartupError::new(format!("{here}: {key} is a text of 1 to 512 characters"))),
    };
    let number = |key: &str, usual: u64, least: u64, most: u64| match table.get(key) {
        None => Ok(usual),
        Some(Value::Integer(number)) => u64::try_from(*number)
            .ok()
            .filter(|number| (least..=most).contains(number))
            .ok_or_else(|| StartupError::new(format!("{here}: {key} is from {least} to {most}"))),
        Some(_) => Err(StartupError::new(format!("{here}: {key} is a whole number"))),
    };
    let Some(provider) = text("provider")?.filter(|one| PROVIDERS.contains(&one.as_str())) else {
        refuse!("{here}: provider is one of {}", PROVIDERS.join(", "));
    };
    let Some(model) = text("model")? else {
        refuse!("{here}: name the model, such as model = \"...\"");
    };
    let usual = match provider.as_str() {
        "anthropic" => "https://api.anthropic.com/v1",
        "gemini" => "https://generativelanguage.googleapis.com/v1beta",
        _ => "https://api.openai.com/v1",
    };
    let base_url = text("base_url")?.unwrap_or_else(|| usual.into());
    let base_url = base_url.trim_end_matches('/').to_owned();
    let found = match host(&base_url) {
        Ok(found) => found,
        Err(why) => refuse!("{here}: base_url {why}"),
    };
    let key = text("key")?;
    if key.as_deref().is_some_and(|name| !name.starts_with("advisor.") || !secret_name(name)) {
        refuse!(
            "{here}: key is the NAME of a secret, such as \"advisor.key\", never the key itself. \
             Store the key with `vector2 secrets set advisor.key`"
        );
    }
    if key.is_none() && !loopback(found) {
        refuse!("{here}: a server on another computer needs key = \"advisor.key\"");
    }
    let files = match table.get("files") {
        None => Vec::new(),
        Some(Value::Array(items)) if items.len() <= 64 => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| StartupError::new(format!("{here}: files is a list of texts")))?,
        Some(_) => refuse!("{here}: files is a list of at most 64 globs, such as [\"features/**/*.py\"]"),
    };
    let effort = text("effort")?;
    if effort.as_deref().is_some_and(|one| !["none", "low", "medium", "high"].contains(&one)) {
        refuse!("{here}: effort is none, low, medium or high");
    }
    Ok(AdvisorSettings {
        provider,
        model,
        base_url,
        key,
        day_limit: number("day_limit", 100_000, 0, 100_000_000)?,
        files,
        max_answer: number("max_answer", 4_000, 100, 32_000)?,
        timeout: number("timeout", 60, 1, 600)?,
        effort,
    })
}

impl Config {
    /// `[advisor]`, checked. None when no file has the section.
    ///
    /// # Errors
    /// A word or a value is wrong, or a key is written in the open.
    pub fn advisor(&self) -> Result<Option<AdvisorSettings>, StartupError> {
        self.values(SECTION).map(|table| parse(&table)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use crate::Config;

    fn read(body: &str) -> Result<Option<super::AdvisorSettings>, v2_core::StartupError> {
        let text = format!("[advisor]\nprovider = \"openai\"\nmodel = \"m\"\n{body}");
        Config::of_text(&text, "dev")?.advisor()
    }

    #[test]
    fn a_key_in_the_open_is_refused_and_never_repeated() {
        for wrong in ["key = \"nvapi-abcdef123456\"", "api_key = \"nvapi-abcdef123456\"", "key = \"shop.nvapi-abcdef123456\""] {
            let message = read(&format!("{wrong}\n")).unwrap_err().to_string();
            assert!(!message.contains("abcdef"), "{message}");
            assert!(message.contains("advisor.key"), "{message}");
        }
    }

    #[test]
    fn plain_http_only_to_this_computer_and_defaults_are_small() {
        let local = read("base_url = \"http://127.0.0.1:11434/v1/\"\n").unwrap().unwrap();
        assert_eq!((local.base_url.as_str(), local.day_limit), ("http://127.0.0.1:11434/v1", 100_000));
        assert!(local.files.is_empty() && local.key.is_none());
        for wrong in ["http://example.com/v1", "http://127.0.0.1.example.com", "https://a@b.com", "ftp://x"] {
            assert!(read(&format!("key = \"advisor.key\"\nbase_url = \"{wrong}\"\n")).is_err(), "{wrong}");
        }
        assert!(read("").is_err(), "a hosted server needs a key");
        assert!(read("key = \"advisor.key\"\n").is_ok());
        assert!(Config::of_text("", "dev").unwrap().advisor().unwrap().is_none());
    }

    #[test]
    fn the_start_takes_the_section_and_stops_on_a_wrong_one() {
        let good = "[advisor]\nprovider = \"gemini\"\nmodel = \"m\"\nkey = \"advisor.key\"\n";
        assert!(Config::of_text(good, "release").unwrap().refuse_unused().is_ok());
        let open = "[advisor]\nprovider = \"gemini\"\nmodel = \"m\"\nkey = \"AIzaSyOpen\"\n";
        assert!(Config::of_text(open, "release").unwrap().refuse_unused().is_err());
    }

    #[test]
    fn the_example_of_the_docs_is_taken() {
        let page = include_str!("../../../docs/advisor.md").replace('\r', "");
        let block = page.split("```toml\n").nth(1).and_then(|rest| rest.split("```").next()).unwrap();
        let found = Config::of_text(block, "dev").unwrap().advisor().unwrap().unwrap();
        assert_eq!(found.base_url, "https://integrate.api.nvidia.com/v1");
    }
}
