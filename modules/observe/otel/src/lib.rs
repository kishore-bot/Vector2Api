//! The module `otel`: exports what Pulse records, as OTLP over HTTP with protobuf.
//!
//! ```toml
//! [pulse]
//! enabled = true
//! sample_every = 100       # which good requests become traces; errors and slow always do
//!
//! [otel]
//! endpoint = "https://collector.example.com:4318"   # http only to this computer
//! every_s = 5              # how often to send
//! queue = 4096             # spans that may wait; more are dropped and counted
//! batch = 512              # spans in one request
//! timeout_s = 10
//! traces = true
//! metrics = true
//! # ca_file = "collector-ca.pem"
//! ```
//!
//! No request waits for it: it reads copies from `engine.pulse/1` on its own thread.
//! At a stop it sends what waits once more, for 2 s at most; the rest is lost.

mod metrics;
mod names;
mod proto;
mod queue;
mod run;
mod settings;
#[cfg(test)]
mod tests;
mod traces;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use v2_client::Client;
use v2_sdk::{Ask, AsyncHost, Call, Error, Host, Module, Reply, Service, Val, Work};

pub use settings::Config;

pub struct State {
    config: Config,
    engine: Ask,
    client: Client,
    host: Host,
    shared: Mutex<run::Shared>,
}

impl State {
    fn shared(&self) -> MutexGuard<'_, run::Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The module. Its settings are the section `[otel]`.
pub struct Otel;

impl Module for Otel {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "otel";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<State>] = &[Service::later("otel.status/1", status)];

    fn open(config: Config, host: &Host) -> Result<State, Error> {
        let engine = host.uses().ask(0)?;
        let client = Client::new(config.client()).map_err(|error| {
            Error::refused("bad_settings", format!("[otel] the HTTPS client cannot start: {error}"))
        })?;
        let shared = run::Shared::new(config.queue)?;
        Ok(State { config, engine, client, host: *host, shared: Mutex::new(shared) })
    }

    fn start(state: Arc<State>, host: AsyncHost) -> Option<Work> {
        Some(Box::pin(async move {
            run::run(state, host.drained()).await;
            Ok(Reply::Nothing)
        }))
    }
}

/// `otel.status/1`: `[sent, failed, dropped, waiting]` spans of this worker.
fn status(call: Call<State>) -> Work {
    Box::pin(async move {
        let numbers = call.instance().shared().status();
        Ok(Reply::Value(Val::list(numbers.map(|number| Val::from(i64::try_from(number).unwrap_or(i64::MAX))))))
    })
}

v2_sdk::export_module!(Otel);
