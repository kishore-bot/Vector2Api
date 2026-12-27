//! What the engine tells the module: the folder of the app and the flavor. A
//! flavor other than `dev` and `uat` is refused here, so `vector2 check` of
//! that flavor names the module, and the app does not start.

use std::path::PathBuf;

use v2_sdk::abi::Value;
use v2_sdk::{Args, Error};

/// Set by the test client around the start of the app: `open`, or `fresh` for
/// the run that makes the database files new.
pub const RUN: &str = "V2_TESTING";

/// The engine's two settings.
pub struct Settings {
    /// Empty for an app that was made with `config=`.
    pub folder: PathBuf,
    pub flavor: String,
}

/// Refuses every flavor in which a test must not run.
///
/// # Errors
/// The flavor is not `dev` or `uat`.
pub fn allowed(flavor: &str) -> Result<(), Error> {
    if matches!(flavor, "dev" | "uat") {
        return Ok(());
    }
    Err(Error::refused(
        "bad_settings",
        format!(
            "the module testing never runs in {flavor}. Take it out of [modules] use for this flavor, \
             with [flavors.{flavor}.modules] use = [...]"
        ),
    ))
}

impl v2_sdk::Settings for Settings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let text = |key: &str| match args.pair(key) {
            Some(Value::Text(text)) => Ok(text.to_owned()),
            _ => Err(Error::refused("bad_settings", "the module testing needs a newer engine. Update vector2api")),
        };
        let flavor = text("flavor")?;
        allowed(&flavor)?;
        Ok(Self { folder: PathBuf::from(text("folder")?), flavor })
    }
}
