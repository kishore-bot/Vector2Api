//! The module `testing`: an app runs in the test process without a port, and a
//! test calls its routes through `engine.call/1`, so permissions, rates,
//! guards, validation and the response model are those of a request.
//!
//! It never opens in `release`. It does nothing until the test client says so
//! with the variable [`settings::RUN`]; then every database of the app must be
//! marked for tests, or the module does not open.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod databases;
mod distinct;
pub mod fuzz;
mod fuzz_form;
mod input;
pub mod judge;
pub mod maker;
mod routes;
pub mod runner;
mod sent;
mod serve;
pub mod settings;
mod values;

use v2_sdk::{Error, Host, Module, Service};

pub use serve::State;
pub use settings::Settings;

/// The module. It has no section of its own.
pub struct Testing;

impl Module for Testing {
    type Settings = Settings;
    type Instance = State;

    const NAME: &'static str = "testing";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<State>] = &[
        Service::now("testing.plan/1", serve::plan),
        Service::later("testing.call/1", serve::call),
        Service::later("testing.request/1", serve::request),
        Service::later("testing.fuzz_routes/1", serve::fuzz_routes),
        Service::later("testing.fuzz_run/1", serve::fuzz_run),
        Service::later("testing.sent/1", sent::sent),
        Service::later("testing.answer/1", sent::answer),
        Service::later("testing.run_jobs/1", sent::run_jobs),
        Service::later("testing.database/1", sent::database),
    ];

    fn open(settings: Settings, host: &Host) -> Result<State, Error> {
        State::open(settings, host)
    }
}

v2_sdk::export_module!(Testing);
