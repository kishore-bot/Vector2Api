//! `[build]`: what `vector2 build` leaves out, and for which server. Only that
//! program uses it; a wrong word stops the start all the same.

use toml::{Table, Value as Toml};
use v2_core::{StartupError, refuse};

use crate::Config;
use crate::file::FILE;

pub(crate) const SECTION: &str = "build";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildSettings {
    /// Files and folders of the app, from its folder, that the server does not need.
    pub leave_out: Vec<String>,
    /// The kind of server. None: the one of this computer.
    pub platform: Option<String>,
}

impl Config {
    /// `[build]` for this flavor.
    ///
    /// # Errors
    /// A key is unknown, or a value has the wrong form.
    pub fn build_settings(&self) -> Result<BuildSettings, StartupError> {
        parse(&self.values(SECTION).unwrap_or_default())
    }
}

fn parse(table: &Table) -> Result<BuildSettings, StartupError> {
    let mut found = BuildSettings::default();
    for (key, value) in table {
        match (key.as_str(), value) {
            ("platform", Toml::String(name)) => found.platform = Some(name.clone()),
            ("platform", _) => refuse!("{FILE} [build]: platform must be a text, such as \"linux-x86_64\""),
            ("leave_out", Toml::Array(items)) => {
                for item in items {
                    found.leave_out.push(place(item)?);
                }
            }
            ("leave_out", _) => refuse!("{FILE} [build]: leave_out must be a list, such as [\"notes\"]"),
            _ => refuse!("{FILE} [build] has {key}, which is unknown. It takes leave_out and platform"),
        }
    }
    Ok(found)
}

/// A file or folder below the app, with `/`.
fn place(item: &Toml) -> Result<String, StartupError> {
    let text = item.as_str().map(|text| text.strip_prefix("./").unwrap_or(text).trim_end_matches('/'));
    let plain = |part: &str| !part.is_empty() && part != "." && part != "..";
    match text {
        Some(text) if !text.contains(['\\', ':', '*', '?']) && text.split('/').all(plain) => Ok(text.to_owned()),
        _ => refuse!(
            "{FILE} [build]: leave_out holds names from the folder of the app, such as \"notes\" or \"docs/drafts\", \
             without .., * and \\. Change {item}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::Config;

    #[test]
    fn the_start_takes_the_section_and_stops_on_a_wrong_one() {
        let good = Config::of_text("[build]\nleave_out = [\"notes\", \"./docs/drafts/\"]\nplatform = \"linux-x86_64\"\n", "release").unwrap();
        assert!(good.refuse_unused().is_ok());
        let read = good.build_settings().unwrap();
        assert_eq!(read.leave_out, ["notes", "docs/drafts"]);
        assert_eq!(read.platform.as_deref(), Some("linux-x86_64"));
        for wrong in ["workers = 2", "leave_out = \"notes\"", "leave_out = [\"../x\"]", "leave_out = [\"/etc\"]", "leave_out = [\"C:/x\"]",
            "leave_out = [\"*.py\"]", "leave_out = [\"\"]", "leave_out = [1]", "platform = 1"]
        {
            let config = Config::of_text(&format!("[build]\n{wrong}\n"), "dev").unwrap();
            let why = config.refuse_unused().unwrap_err().to_string();
            assert!(why.contains("[build]"), "{why}");
        }
    }

    #[test]
    fn a_flavor_may_say_it_in_another_way() {
        let config = Config::of_text("[build]\nleave_out = [\"a\"]\n[flavors.uat.build]\nleave_out = [\"b\"]\n", "uat").unwrap();
        assert_eq!(config.build_settings().unwrap().leave_out, ["b"]);
    }
}
