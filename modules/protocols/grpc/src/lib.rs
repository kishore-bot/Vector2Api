//! The module `grpc`: the routes of the app over gRPC (HTTP/2 and 3). Unary
//! calls and server streams; a client stream is not offered, and neither is
//! reflection.
//!
//! ```toml
//! [grpc]
//! proto = "grpc.proto"   # written by `vector2 grpc proto`; commit it
//! package = "app"
//! ```
//!
//! Each route is the method `package.Unit/Method`. A call passes `engine.call/1`
//! (a stream `engine.open/1`) with the handle of the caller, so permission,
//! tenant, rate, type and payment checks are those of a normal request.

mod codec;
mod command;
mod health;
mod model;
mod numbers;
mod schema;
mod serve;
mod settings;
mod state;
#[cfg(test)]
mod tests;
mod wire;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;
pub use state::State;

/// The module. Its settings are the section `[grpc]`.
pub struct Grpc;

impl Module for Grpc {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "grpc";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A call waits for its route, and a stream stays. Refusals must not wait behind them.
    const RUNNING: usize = 512;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("grpc.call/1", serve::call),
        Service::now("grpc.paths/1", state::paths),
        Service::later("grpc.prepare/1", state::prepare),
        Service::later("grpc.command/1", command::run),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::new(settings, host)
    }
}

v2_sdk::export_module!(Grpc);
