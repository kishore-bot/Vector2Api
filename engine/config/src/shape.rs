//! `[shape]`: how the application is meant to run.

use v2_core::StartupError;

use crate::file::Config;
use crate::settings::{choice, optional};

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
