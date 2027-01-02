//! The module `sandbox`: Python text that nobody has checked runs in its own
//! process, which Linux isolates (`linux`). There is no run without isolation:
//! where a step cannot be done, the call is refused and nothing of the text runs.

mod outcome;
mod places;
mod service;
mod settings;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::service::State;
use crate::settings::SandboxSettings;

/// The module.
pub struct Sandbox;

impl Module for Sandbox {
    type Settings = SandboxSettings;
    type Instance = Arc<State>;

    const NAME: &'static str = "sandbox";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("sandbox.run/1", service::run),
        Service::now("sandbox.permission/1", service::permission),
    ];

    fn open(settings: SandboxSettings, _host: &Host) -> Result<Arc<State>, Error> {
        Ok(Arc::new(State::new(settings)))
    }
}

v2_sdk::export_module!(Sandbox);
