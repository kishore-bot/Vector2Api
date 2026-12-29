//! The settings the engine gives: `[ai]` and `[ai.NAME]` as `entries`, each a list
//! of `[key, value]` pairs. Every entry is checked here, so a wrong one is refused
//! before any connection is made.

use std::sync::Arc;

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::profile::Profile;

/// All profiles of the module, checked.
pub struct GatewaySettings {
    profiles: Vec<(String, Arc<Profile>)>,
}

impl Settings for GatewaySettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut profiles: Vec<(String, Arc<Profile>)> = Vec::new();
        for (name, inner) in args.entries()? {
            if profiles.iter().any(|(seen, _)| seen == name) {
                return Err(Error::refused("bad_settings", format!("[ai.{name}] is written twice; keep one")));
            }
            let items = pairs_of(name, &inner)?;
            let profile = Profile::parse(name, &items).map_err(|text| Error::refused("bad_settings", text))?;
            profiles.push((name.to_owned(), Arc::new(profile)));
        }
        if profiles.is_empty() {
            return Err(Error::refused("bad_settings", "[ai] needs provider and model, such as provider = \"openai\""));
        }
        Ok(Self { profiles })
    }
}

impl GatewaySettings {
    /// Settings from already checked profiles. Only the tests use it: the engine gives the settings.
    #[cfg(test)]
    pub(crate) fn from_profiles(profiles: Vec<(String, Profile)>) -> Self {
        Self { profiles: profiles.into_iter().map(|(name, profile)| (name, Arc::new(profile))).collect() }
    }

    /// The profile with this name. `""` is `[ai]`.
    pub(crate) fn profile(&self, name: &str) -> Option<Arc<Profile>> {
        self.profiles.iter().find(|(seen, _)| seen == name).map(|(_, profile)| Arc::clone(profile))
    }
}

/// The pairs of one entry. Text, numbers and booleans become text; a null is left
/// out, so its default applies. `redact` is the one list: its names are kept with
/// commas between them. A TOML table already comes as its text.
fn pairs_of(entry: &str, args: &Args<'_>) -> Result<Vec<(String, String)>, Error> {
    let place = if entry.is_empty() { "ai".to_owned() } else { format!("ai.{entry}") };
    let Val::List(items) = args.to_val() else {
        return Err(Error::refused("bad_settings", "the entry must be a list of [key, value] pairs"));
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let Val::List(mut pair) = item else {
            return Err(Error::refused("bad_settings", "each setting must be a [key, value] pair"));
        };
        if pair.len() != 2 {
            return Err(Error::refused("bad_settings", "each setting must be a [key, value] pair"));
        }
        let value = pair.pop().unwrap_or(Val::Null);
        let Val::Text(key) = pair.pop().unwrap_or(Val::Null) else {
            return Err(Error::refused("bad_settings", "a setting key must be text"));
        };
        let text = match value {
            Val::Null => continue,
            value if key == "redact" => settings::texts(&place, &key, value)?.join(","),
            Val::Text(text) => text,
            Val::Int(number) => number.to_string(),
            Val::Float(number) => number.to_string(),
            Val::Bool(flag) => flag.to_string(),
            Val::Bytes(_) | Val::List(_) => {
                return Err(Error::refused("bad_settings", format!("[{place}] {key} must be a number or a text, such as {key} = \"...\"")));
            }
        };
        pairs.push((key, text));
    }
    Ok(pairs)
}
