//! v2-pack: packs one Vector2API module into an installable wheel.
//!
//! This is a developer tool of the repo. Users never run it; they install the
//! wheels it makes. The binary in `main.rs` is a thin shell over `pack::pack`.

pub mod args;
pub mod build;
pub mod layout;
pub mod manifest;
pub mod metadata;
pub mod module;
pub mod pack;
pub mod platform;
pub mod record;
pub mod repo;
pub mod target;
pub mod version;
pub mod wheel;
