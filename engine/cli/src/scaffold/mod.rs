//! `vector2 new`, `new feature`, `new container`, `split` and `join`. It lives in the engine's
//! command line, not in a module: `new` runs where there is no app and no module
//! yet. What needs Python (the names of its library, the syntax of `app.py`, the
//! app as the engine read it) comes in as plain data from the `python` crate.

mod app_py;
mod container;
mod container_add;
mod diff;
mod facts;
mod feature;
mod fields;
mod full;
mod look;
mod names;
mod new;
mod plan;
mod reshape;
mod templates;
mod toml_text;
mod venv;
mod write;

#[cfg(test)]
mod container_tests;
#[cfg(test)]
mod feature_tests;
#[cfg(test)]
mod tests;

pub use app_py::{Spots, wire};
pub use container::{Program, Setup, commands, installed_program};
pub use container_add::{Added, new_container};
pub use facts::{Facts, FeatureFacts, Link};
pub use feature::{AppSource, Callers, new_feature};
pub use look::names_callers;
pub use names::{Taken, check_feature, check_project};
pub use new::{Made, new_app};
pub use reshape::reshape;

/// How an app runs (`[shape] kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Monolith,
    Modular,
    Services,
}

impl Shape {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "monolith" => Some(Self::Monolith),
            "modular" => Some(Self::Modular),
            "services" => Some(Self::Services),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Monolith => "monolith",
            Self::Modular => "modular",
            Self::Services => "services",
        }
    }
}
