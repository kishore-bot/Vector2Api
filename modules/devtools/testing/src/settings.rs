//! What the engine tells the module: the folder of the app and the flavor. A
//! flavor other than `dev` and `uat` is refused here, so `vector2 check` of
//! that flavor names the module, and the app does not start.

use std::path::PathBuf;

use v2_sdk::abi::Value;
use v2_sdk::{Args, Error};

/// Set by the test client around the start of the app: `open`, or `fresh` for
/// the run that makes the database files new.
pub const RUN: &str = "V2_TESTING";

/// Set by the fuzz run for the process of the app: `new` for the first start,
/// which makes the database files, then `again`.
pub const FUZZ: &str = "V2_FUZZ";

/// The network namespace of the fuzz run, which the process of the app must
/// have left.
pub const OUTER_NET: &str = "V2_FUZZ_NET";

/// Where Linux says in which network namespace a process is.
pub const NET_NAMESPACE: &str = "/proc/self/ns/net";

/// Whether this process has a network of its own, with no way out. `outer` is
/// the namespace of the fuzz run.
///
/// # Errors
/// It is the same namespace, or it cannot be told.
pub fn closed_network(outer: Option<&str>) -> Result<(), Error> {
    let own = std::fs::read_link(NET_NAMESPACE).ok();
    match (own, outer) {
        (Some(own), Some(outer)) if !outer.is_empty() && own != std::path::Path::new(outer) => Ok(()),
        _ => Err(Error::refused(
            "network_open",
            "the network of the app is not closed, so nothing is fuzzed. Start it with vector2 test --fuzz",
        )),
    }
}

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

#[cfg(test)]
mod tests {
    use super::closed_network;

    #[test]
    fn a_process_in_the_network_of_the_run_is_not_closed() {
        let own = std::fs::read_link(super::NET_NAMESPACE).map(|link| link.display().to_string());
        assert!(closed_network(None).is_err());
        assert!(closed_network(Some("")).is_err());
        assert!(closed_network(own.ok().as_deref()).is_err());
    }
}
