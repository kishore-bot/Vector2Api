//! `vector.toml` and `secrets.toml`, checked once before the application starts.
//!
//! A section is read only through a type, so every value has a type and
//! limits. A section or key that nothing uses is an error, because it is
//! mostly a typo.

// Printing does not panic when the reader is gone.
#[path = "../../cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod advisor;
mod answers;
mod build;
mod file;
mod imports;
mod modules;
mod pools;
mod pulse;
pub mod private;
pub mod redact;
mod rows;
pub mod rules;
mod security;
mod session_cookies;
pub mod shown;
pub mod vault_cli;
mod settings;
mod shape;
mod vault;
mod web;

pub use advisor::{AdvisorSettings, PROVIDERS, loopback};
pub use answers::AnswerSettings;
pub use build::BuildSettings;
pub use file::{Config, FILE, SectionType, free_section};
pub use modules::{EntryKind, SECTION as MODULES_SECTION};
pub use rows::{Row, RowSource};
pub use pools::PoolSettings;
pub use pulse::PulseSettings;
pub use settings::{AppSettings, ErrorShape, LogForm, EventLoop, LimitSettings, ServerSettings};
pub use security::SecuritySettings;
pub use v2_core::login_age;
pub use session_cookies::SessionCookieSettings;
pub use shape::{SERVICE_VARIABLE, ServiceSettings, Shape};
pub use vault::{FILE as SECRETS_FILE, KEY_FILE_VARIABLE, Vault};
pub use web::{CODINGS, CompressionSettings, CorsSettings};

/// The flavors of an application. Each one may change single values of
/// `vector.toml`, and has its own secrets.
pub const FLAVORS: [&str; 3] = ["dev", "uat", "release"];
/// Names the flavor of this process. Set by `vector2 dev` and `vector2 run`.
pub const FLAVOR_VARIABLE: &str = "VECTOR_FLAVOR";
