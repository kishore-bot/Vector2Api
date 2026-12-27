//! `[shape]`: how the application is meant to run.

use v2_core::{StartupError, refuse};

use crate::file::Config;
use crate::settings::{choice, optional};

/// Names the service of this process. Set by `vector2 run --service NAME`.
pub const SERVICE_VARIABLE: &str = "VECTOR_SERVICE";

/// `[services.NAME]`: one app of a split application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSettings {
    /// Also the name in its certificate.
    pub name: String,
    pub features: Vec<String>,
    /// Where the others reach its listener for services, `https://host:port`.
    pub urls: Vec<String>,
}

/// One code, three shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// One app, and a feature may use any service of another one.
    Monolith,
    /// One app, and a feature uses another one only through its contract.
    Modular,
    /// One app for each service, each one modular.
    Services,
}

impl Shape {
    pub fn name(self) -> &'static str {
        match self {
            Self::Monolith => "monolith",
            Self::Modular => "modular",
            Self::Services => "services",
        }
    }
}

impl Config {
    /// The `[services.NAME]` sections, in the order of their names.
    ///
    /// # Errors
    /// A name that cannot stand in a certificate, a wrong key, or a feature in
    /// two services.
    pub fn services(&mut self) -> Result<Vec<ServiceSettings>, StartupError> {
        let Some(table) = self.values("services") else {
            return Ok(Vec::new());
        };
        self.claim("services");
        let mut found: Vec<ServiceSettings> = Vec::new();
        for (name, value) in &table {
            let letter = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
            if name.is_empty() || name.len() > 63 || !name.chars().all(letter) {
                refuse!("vector.toml [services.{name}]: use small letters, digits and - in the name");
            }
            let Some(one) = value.as_table() else {
                refuse!("vector.toml [services]: {name} must be a section, [services.{name}]");
            };
            if let Some(key) = one.keys().find(|key| !["features", "url"].contains(&key.as_str())) {
                refuse!("vector.toml [services.{name}]: {key} is not known. Use features and url");
            }
            let texts = |key: &str| -> Option<Vec<String>> {
                let value = one.get(key)?;
                if let Some(text) = value.as_str() {
                    return Some(vec![text.into()]);
                }
                let list = value.as_array()?.iter();
                list.map(|item| item.as_str().map(String::from)).collect()
            };
            let (Some(features), Some(urls)) = (texts("features"), texts("url")) else {
                refuse!(
                    "vector.toml [services.{name}]: write features = [\"NAME\"] and \
                     url = \"https://host:port\" (or a list of them)"
                );
            };
            if urls.is_empty() || features.is_empty() {
                refuse!("vector.toml [services.{name}]: features and url need a value");
            }
            for feature in &features {
                if found.iter().any(|other| other.features.contains(feature)) {
                    refuse!("vector.toml [services]: the feature {feature} is in two services");
                }
            }
            found.push(ServiceSettings {
                name: name.clone(),
                features,
                urls,
            });
        }
        Ok(found)
    }

    /// `[shape] kind`. None: the file does not say, and the app decides.
    ///
    /// # Errors
    /// Another word, or another key.
    pub fn shape(&mut self) -> Result<Option<Shape>, StartupError> {
        let fields = vec![optional(
            "kind",
            choice(["monolith", "modular", "services"]),
            "null",
        )];
        let mut values = self.fields("shape", "ShapeSettings", fields)?;
        Ok(values.text().map(|word| match word.as_str() {
            "monolith" => Shape::Monolith,
            "services" => Shape::Services,
            _ => Shape::Modular,
        }))
    }
}
