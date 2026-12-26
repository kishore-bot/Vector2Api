//! Every setting with its value and where that comes from, for `config show`.

use std::fmt;

use toml::Value as Toml;

use crate::file::Config;
use crate::redact::REDACTED;
use crate::{LimitSettings, SECRETS_FILE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Such as `shop.page`.
    pub name: String,
    /// As JSON or TOML. A secret is never shown.
    pub value: String,
    pub from: RowSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowSource {
    Default,
    Code,
    AllFlavors,
    Flavor(String),
    Secrets,
}

impl fmt::Display for RowSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Default => "default",
            Self::Code => "code",
            Self::AllFlavors => "all flavors",
            Self::Flavor(name) => name,
            Self::Secrets => SECRETS_FILE,
        })
    }
}

impl Config {
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        // The limits that differ from the defaults come from the code.
        let mut usual = Config::of_text("", "dev").expect("an empty file");
        let _ = usual.limits(LimitSettings::default());
        let usual = usual.used.pop().map(|(_, ty)| ty);
        for (section, ty) in &self.used {
            let base = self.base.get(section).and_then(Toml::as_table);
            for (at, field) in ty.fields().iter().enumerate() {
                let name = format!("{section}.{}", field.name);
                let default = field.default.as_deref().unwrap_or_default();
                let default = String::from_utf8_lossy(default).into_owned();
                let changed = self
                    .changes(section)
                    .and_then(|table| table.get(&*field.name));
                let (value, from) = if ty.secrets.contains(&field.name) {
                    match self.vault.as_ref().is_some_and(|vault| vault.has(&name)) {
                        true => (REDACTED.into(), RowSource::Secrets),
                        false => ("null".into(), RowSource::Default),
                    }
                } else if let Some(value) = changed {
                    (value.to_string(), RowSource::Flavor(self.flavor.clone()))
                } else if let Some(value) = base.and_then(|table| table.get(&*field.name)) {
                    (value.to_string(), RowSource::AllFlavors)
                } else {
                    let same = section != "limits"
                        || usual.as_ref().is_some_and(|usual| {
                            usual.fields()[at].default.as_deref() == field.default.as_deref()
                        });
                    let from = if same {
                        RowSource::Default
                    } else {
                        RowSource::Code
                    };
                    (default, from)
                };
                rows.push(Row { name, value, from });
            }
        }
        rows
    }
}
