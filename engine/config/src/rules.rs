//! What a flavor warns about or refuses. `vector2 check` prints it, and
//! `vector2 run` does not start when a rule is refused.
//!
//! A secret is only measured here. Its value is never put in a message.

use std::fmt;
use std::time::SystemTime;

use v2_core::{StartupError, refuse};

use crate::file::{Config, FILE};
use crate::settings::LimitSettings;
use crate::vault::{FILE as SECRETS_FILE, Vault};

const KEY_MAX_AGE_DAYS: u64 = 365;
const MIN_SECRET_LENGTH: usize = 16;
/// Values that tutorials and templates ship with.
const KNOWN_DEFAULTS: [&str; 15] = [
    "changeme",
    "change-me",
    "change_me",
    "password",
    "secret",
    "secrets",
    "default",
    "admin",
    "test",
    "example",
    "demo",
    "todo",
    "dev",
    "letmein",
    "your-secret-here",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Refuse,
}

/// The level of a rule in dev, uat and release.
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    pub name: &'static str,
    pub levels: [Level; 3],
}

use Level::{Ok as Fine, Refuse, Warn};

const fn rule(name: &'static str, levels: [Level; 3]) -> Rule {
    Rule { name, levels }
}

pub const SERVER_CERTIFICATE: Rule = rule("tls.server_certificate", [Fine, Refuse, Refuse]);
pub const CONFIG_INVALID: Rule = rule("config.invalid", [Refuse, Refuse, Refuse]);
pub const CORS_ANY_ORIGIN: Rule = rule("web.cors_any_origin", [Fine, Fine, Refuse]);
pub const SECRET_UNREADABLE: Rule = rule("secrets.unreadable", [Refuse, Refuse, Refuse]);
pub const WEAK_SECRET: Rule = rule("keys.weak_secret", [Warn, Refuse, Refuse]);
/// Told, never refused: an app that ran yesterday must start again today, and the
/// time of a file also changes with a copy.
pub const OLD_KEY: Rule = rule("keys.old_key", [Warn, Warn, Warn]);
pub const OLD_KEYS_KEPT: Rule = rule("secrets.old_keys_kept", [Warn, Warn, Warn]);

impl Rule {
    pub fn level(&self, flavor: &str) -> Level {
        let at = crate::FLAVORS.iter().position(|name| *name == flavor);
        // An unknown flavor gets the strictest one.
        self.levels[at.unwrap_or(2)]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub flavor: String,
    pub rule: &'static str,
    /// Refused, or only a warning.
    pub refused: bool,
    pub setting: String,
    /// Such as `vector.toml line 4`.
    pub place: String,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = if self.refused { "error" } else { "warning" };
        let Self {
            flavor,
            setting,
            message,
            place,
            ..
        } = self;
        write!(f, "{level}: [{flavor}] {setting}: {message} ({place})")
    }
}

/// Collects what the rules of one flavor find. A module adds its own.
pub struct Findings<'c> {
    pub config: &'c Config,
    found: Vec<Finding>,
}

impl Findings<'_> {
    pub fn add(&mut self, rule: Rule, setting: &str, place: String, message: String) {
        let level = rule.level(&self.config.flavor);
        if level != Level::Ok {
            self.found.push(Finding {
                flavor: self.config.flavor.clone(),
                rule: rule.name,
                refused: level == Level::Refuse,
                setting: setting.into(),
                place,
                message,
            });
        }
    }
}

/// Every rule of the engine for the flavor of `config`.
pub fn check(config: &mut Config) -> Result<Vec<Finding>, StartupError> {
    let server = config.server()?;
    let cors = config.cors()?;
    let mut findings = Findings {
        config,
        found: Vec::new(),
    };
    if server.cert.is_none() || server.key.is_none() {
        findings.add(
            SERVER_CERTIFICATE,
            "server.cert",
            line_of(config, "server", "cert"),
            "set cert and key in [server]. Only dev makes its own certificate. To try the app here: vector2 dev".into(),
        );
    }
    if cors.is_some_and(|cors| cors.any_origin()) {
        findings.add(
            CORS_ANY_ORIGIN,
            "cors.origins",
            line_of(config, "cors", "origins"),
            "release does not allow every origin. List the exact origins".into(),
        );
    }
    if let Some(vault) = &config.vault {
        check_vault(&mut findings, vault);
    }
    Ok(findings.found)
}

/// Reads every engine section as the start does, so a wrong value is found, then
/// asks the rules.
pub(crate) fn check_engine(config: &mut Config) -> Result<Vec<Finding>, StartupError> {
    config.app()?;
    config.limits(LimitSettings::default())?;
    config.compression()?;
    config.security()?;
    config.pulse()?;
    config.shape()?;
    config.services()?;
    config.module_names()?;
    config.advisor()?;
    // The server, CORS and the vault are read by the rules themselves.
    check(config)
}

/// The rules of each flavor that the files name. A flavor that does not load
/// at all is one error, with the message of the loader.
pub fn check_all(config: &Config) -> Vec<Finding> {
    each_flavor(config, |view| {
        view.refuse_unused()?;
        check(view)
    })
}

/// [`check_all`] for an app that did not load. Its classes are not known, so nobody
/// can say that a section is used by none of them: only what the engine reads
/// itself is judged.
pub fn check_unloaded(config: &Config) -> Vec<Finding> {
    each_flavor(config, check_engine)
}

fn each_flavor(
    config: &Config,
    rules: impl Fn(&mut Config) -> Result<Vec<Finding>, StartupError>,
) -> Vec<Finding> {
    let mut found = Vec::new();
    for flavor in config.flavors() {
        let checked = config.for_flavor(&flavor).and_then(|mut view| rules(&mut view));
        match checked {
            Ok(findings) => found.extend(findings),
            Err(error) => found.push(Finding {
                flavor,
                rule: CONFIG_INVALID.name,
                refused: true,
                setting: FILE.into(),
                place: FILE.into(),
                message: error.to_string(),
            }),
        }
    }
    found
}

/// For `vector2 run`: refuses to start when a rule is broken. Gives the warnings.
pub fn enforce(config: &mut Config) -> Result<Vec<Finding>, StartupError> {
    let (refused, warnings): (Vec<_>, Vec<_>) =
        check(config)?.into_iter().partition(|found| found.refused);
    if !refused.is_empty() {
        let lines: Vec<String> = refused
            .iter()
            .map(|one| format!("{}: {} ({})", one.setting, one.message, one.place))
            .collect();
        refuse!(
            "cannot start {}, a rule is broken: {}",
            config.flavor,
            lines.join("; ")
        );
    }
    Ok(warnings)
}

fn check_vault(findings: &mut Findings<'_>, vault: &Vault) {
    let flavor = findings.config.flavor.clone();
    let place = format!("{SECRETS_FILE} [{flavor}]");
    let key = vault.key_file();
    let made = std::fs::metadata(&key)
        .and_then(|file| file.modified())
        .ok();
    let age = made.and_then(|made| SystemTime::now().duration_since(made).ok());
    let days = age.map_or(0, |age| age.as_secs() / 86_400);
    if vault.names().next().is_some() && days > KEY_MAX_AGE_DAYS {
        findings.add(
            OLD_KEY,
            &format!("{flavor} key"),
            key.display().to_string(),
            format!("the key is {days} days old. Make a new one with `vector2 secrets rotate --flavor {flavor}`"),
        );
    }
    // A served release app never opens the key of the advisor.
    let release = flavor == "release";
    for name in vault.names().filter(|name| !(release && name.starts_with("advisor."))) {
        match vault.get(name) {
            Err(error) => {
                findings.add(SECRET_UNREADABLE, name, place.clone(), error.to_string());
            }
            Ok(value) => {
                if let Some(problem) = weakness(&value) {
                    findings.add(WEAK_SECRET, name, place.clone(), problem);
                }
            }
        }
    }
    match vault.old_keys() {
        Err(error) => findings.add(SECRET_UNREADABLE, "secrets", place, error.to_string()),
        Ok(old) if !old.is_empty() => findings.add(
            OLD_KEYS_KEPT,
            &format!("{flavor} keys"),
            vault.old_keys_file().display().to_string(),
            format!(
                "{} old key(s) still open values. Once every server has the new key, run \
                 `vector2 secrets retire --flavor {flavor}`",
                old.len()
            ),
        ),
        Ok(_) => {}
    }
}

fn weakness(value: &str) -> Option<String> {
    if KNOWN_DEFAULTS.contains(&&*value.to_lowercase()) {
        let hint = "it is a known default value. Store a new one with `vector2 secrets set`";
        return Some(hint.into());
    }
    if value.chars().count() < MIN_SECRET_LENGTH {
        return Some(format!("it is shorter than {MIN_SECRET_LENGTH} characters"));
    }
    let mut kinds: Vec<char> = value.chars().collect();
    kinds.sort_unstable();
    kinds.dedup();
    (kinds.len() < 4).then(|| "it repeats a few characters".into())
}

/// `vector.toml line N` of a key, or of its section. The table of the flavor
/// comes first.
pub fn line_of(config: &Config, section: &str, key: &str) -> String {
    let text = std::fs::read_to_string(config.folder.join(FILE)).unwrap_or_default();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    // Without the key anywhere: the header of the first table of the section.
    let mut header_at = None;
    for header in [
        format!("[flavors.{}.{section}]", config.flavor),
        format!("[{section}]"),
    ] {
        if let Some(start) = lines.iter().position(|line| *line == header) {
            header_at.get_or_insert(start + 1);
            let mut inside = lines[start + 1..]
                .iter()
                .take_while(|line| !line.starts_with('['));
            let named = |line: &&str| {
                let rest = line.strip_prefix(key);
                rest.is_some_and(|rest| rest.trim_start().starts_with('='))
            };
            if let Some(at) = inside.position(named) {
                return format!("{FILE} line {}", start + 2 + at);
            }
        }
    }
    if let Some(line) = header_at {
        return format!("{FILE} line {line}");
    }
    format!("{FILE} [{section}]")
}

#[cfg(test)]
mod tests {
    use super::{check_all, check_unloaded};
    use crate::file::Config;

    fn texts(text: &str, unloaded: bool) -> Vec<String> {
        let config = Config::of_text(text, "dev").expect("valid TOML");
        let found = if unloaded { check_unloaded(&config) } else { check_all(&config) };
        found.into_iter().map(|one| one.message).collect()
    }

    #[test]
    fn without_the_classes_no_section_is_called_unused() {
        let text = "[app]\nname = \"t\"\n[shop]\ncurrency = \"EUR\"\n";
        assert_eq!(texts(text, true), Vec::<String>::new());
        let known = texts(text, false);
        assert!(known.iter().any(|one| one.contains("nothing uses it")), "{known:?}");
    }

    #[test]
    fn a_wrong_value_is_still_found() {
        let found = texts("[app]\nname = 5\n", true);
        assert!(found.len() == 1 && found[0].contains("[app]"), "{found:?}");
    }
}
#[cfg(test)]
mod lines {
    use super::line_of;
    use crate::file::Config;

    #[test]
    fn a_key_of_the_base_is_named_also_when_the_flavor_has_the_section() {
        let folder = tempfile::tempdir().unwrap();
        let text = "[server]\ncert = \"a.pem\"\n[flavors.uat.server]\nport = 1\n";
        std::fs::write(folder.path().join("vector.toml"), text).unwrap();
        let config = Config::open(folder.path(), "uat", true).unwrap();
        assert_eq!(line_of(&config, "server", "cert"), "vector.toml line 2");
        assert_eq!(line_of(&config, "server", "port"), "vector.toml line 4");
        assert_eq!(line_of(&config, "server", "nothing"), "vector.toml line 3");
    }
}
