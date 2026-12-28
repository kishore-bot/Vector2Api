//! `[session]`: the sealed cookies of `CookieSession`. Read only by an app that
//! takes one.

use std::fmt;

use v2_core::{StartupError, refuse};
use v2_schema::{Data, Type, Value};

use crate::file::{Config, SectionType};
use crate::settings::{TEXT, choice, optional};

/// The shortest secret that is taken, in characters.
const MIN_KEY: usize = 32;
const LEAST_AGE: u32 = 60;
const MOST_AGE: u32 = 90 * 86_400;

/// `[session]`
#[derive(Clone, PartialEq, Eq)]
pub struct SessionCookieSettings {
    /// Seconds from the last save.
    pub age: u32,
    pub strict: bool,
    pub key: String,
    /// Still opens what it sealed.
    pub previous_key: Option<String>,
}

/// The keys are never shown.
impl fmt::Debug for SessionCookieSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SessionCookieSettings(age={}, strict={})", self.age, self.strict)
    }
}

/// `"30m"`, `"12h"` or `"7d"` as seconds, from 1 minute to 90 days.
fn age_of(text: &str) -> Option<u32> {
    let unit = match text.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3600,
        b'd' => 86_400,
        _ => return None,
    };
    let digits = &text[..text.len() - 1];
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seconds = digits.parse::<u32>().ok()?.checked_mul(unit)?;
    (LEAST_AGE..=MOST_AGE).contains(&seconds).then_some(seconds)
}

impl Config {
    /// `[session]`, checked.
    ///
    /// # Errors
    /// No key, a key that is too short, or a value that is not one.
    pub fn session_cookies(&mut self) -> Result<SessionCookieSettings, StartupError> {
        let ty = SectionType {
            class: "CookieSession".into(),
            ty: Type::Object(vec![
                optional("age", TEXT, "\"7d\""),
                optional("same_site", choice(["lax", "strict"]), "\"lax\""),
                optional("key", TEXT, "null"),
                optional("previous_key", TEXT, "null"),
            ]),
            secrets: vec!["key".into(), "previous_key".into()],
        };
        let data = self.read("session", &ty)?;
        let Data::Object(values) = data else {
            refuse!("vector.toml [session] is a section");
        };
        let mut values = values.into_iter().map(|one| match one {
            Some(Data::Value(Value::Text(text))) => Some(String::from(text)),
            _ => None,
        });
        let mut next = || values.next().flatten();
        let said = next().unwrap_or_else(|| "7d".into());
        let Some(age) = age_of(&said) else {
            refuse!("vector.toml [session]: age is a time from \"1m\" to \"90d\", such as \"7d\"");
        };
        let strict = next().is_some_and(|word| word == "strict");
        let flavor = &self.flavor;
        let Some(key) = next() else {
            refuse!(
                "CookieSession needs the secret session.key of at least {MIN_KEY} characters. Store it \
                 with `vector2 secrets set session.key --flavor {flavor}`"
            );
        };
        let previous_key = next();
        for (name, value) in [("session.key", Some(&key)), ("session.previous_key", previous_key.as_ref())] {
            if value.is_some_and(|value| value.len() < MIN_KEY) {
                refuse!("{name} needs at least {MIN_KEY} characters");
            }
        }
        Ok(SessionCookieSettings { age, strict, key, previous_key })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn read(text: &str) -> Result<SessionCookieSettings, StartupError> {
        Config::of_text(text, "dev").unwrap().session_cookies()
    }

    #[test]
    fn the_key_is_needed_and_long_and_never_shown() {
        let missing = read("").unwrap_err().to_string();
        assert!(missing.contains("vector2 secrets set session.key --flavor dev"), "{missing}");
        assert!(read("[session]\nkey = \"short\"\n").is_err());
        assert!(read(&format!("[session]\nkey = \"{KEY}\"\nprevious_key = \"short\"\n")).is_err());
        let found = read(&format!("[session]\nkey = \"{KEY}\"\n")).unwrap();
        assert_eq!((found.age, found.strict, found.previous_key.is_none()), (7 * 86_400, false, true));
        assert!(!format!("{found:?}").contains("0123"));
    }

    #[test]
    fn the_age_is_one_minute_to_ninety_days() {
        for (age, seconds) in [("1m", 60), ("12h", 43_200), ("90d", 90 * 86_400)] {
            let text = format!("[session]\nkey = \"{KEY}\"\nage = \"{age}\"\nsame_site = \"strict\"\n");
            let found = read(&text).unwrap();
            assert_eq!((found.age, found.strict), (seconds, true), "{age}");
        }
        for bad in ["59s", "91d", "7", "d", "-1d", "1w"] {
            assert!(read(&format!("[session]\nkey = \"{KEY}\"\nage = \"{bad}\"\n")).is_err(), "{bad}");
        }
        assert!(read(&format!("[session]\nkey = \"{KEY}\"\nsame_site = \"none\"\n")).is_err());
    }
}
