//! The module `pulse`: requests, errors and times of the running app.
//!
//! ```toml
//! [pulse]
//! enabled = true        # the engine records
//! sample_every = 0      # also keep one of this many good requests (0: errors and slow only)
//! slow_ms = 100
//! metrics = true        # GET /metrics, Prometheus text
//! health = true         # GET /healthz (the process lives) and /readyz (the databases answer)
//! permission = "pulse.read"
//! local = false         # true: a caller on this computer needs no permission (usual in dev only)
//! ```
//!
//! Each worker reads `engine.pulse/1`, keeps numbers in buckets of fixed size and
//! writes them to `.vector/pulse/` in the app folder, readable by its owner only.
//! `vector2 pulse` and `/metrics` read the files of all workers.

mod agents_text;
mod collect;
mod counts;
mod command;
mod history;
mod http;
mod prometheus;
/// The two files with which the VS Code extension reads our `--json` lines, so
/// a test can read what this module writes.
#[cfg(test)]
#[path = "../../../../tools/studio/server/src/server/pulse_line.rs"]
mod pulse_line;
#[cfg(test)]
#[path = "../../../../tools/studio/server/src/read.rs"]
mod read;
mod ready;
mod report;
mod snapshot;
mod store;
#[cfg(test)]
mod tests;
mod text;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use v2_sdk::{Args, Ask, AsyncHost, Call, Error, Host, Module, Reply, Service, Settings, Val, Work};

use collect::Collected;

/// `[pulse]` as this module reads it. The engine checks the other keys.
pub struct Config {
    folder: PathBuf,
    enabled: bool,
    permission: String,
    /// How long `/readyz` waits for one database.
    ready_timeout: Duration,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let flag = |key| matches!(args.pair(key), Some(v2_sdk::abi::Value::Bool(true)));
        let permission = match args.pair("permission") {
            Some(v2_sdk::abi::Value::Text(text)) => text.to_owned(),
            _ => "pulse.read".to_owned(),
        };
        let ready_timeout = match args.pair("ready_timeout") {
            None => Duration::from_secs(2),
            Some(v2_sdk::abi::Value::Int(seconds)) if (1..=60).contains(&seconds) => Duration::from_secs(seconds.unsigned_abs()),
            Some(_) => return Err(Error::refused("E_VALIDATION", "vector.toml [pulse] ready_timeout must be whole seconds, 1 to 60")),
        };
        Ok(Self { folder: args.folder()?.into(), enabled: flag("enabled"), permission, ready_timeout })
    }
}

pub struct State {
    config: Config,
    engine: Ask,
    host: Host,
    collected: Mutex<Collected>,
    /// Shared with the look, which runs beside the calls.
    readiness: Arc<Mutex<ready::Readiness>>,
}

impl State {
    fn collected(&self) -> MutexGuard<'_, Collected> {
        self.collected.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The module. Its settings are the section `[pulse]`.
pub struct Pulse;

impl Module for Pulse {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "pulse";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<State>] = &[
        Service::later("pulse.read/1", read),
        Service::later("pulse.http/1", http::service),
        Service::later("pulse.command/1", command::service),
    ];

    fn open(config: Config, host: &Host) -> Result<State, Error> {
        let engine = host.uses().ask(0)?;
        Ok(State { config, engine, host: *host, collected: Mutex::new(Collected::new(std::process::id())), readiness: Arc::default() })
    }

    fn start(state: Arc<State>, host: AsyncHost) -> Option<Work> {
        Some(Box::pin(async move {
            collect::run(&state, &host).await;
            Ok(Reply::Nothing)
        }))
    }
}

/// `pulse.read/1`: the report of all workers, as JSON bytes. On the thread of
/// the module: it reads files.
fn read(call: Call<State>) -> Work {
    Box::pin(async move {
        let report = report::of(&command::snapshots(call.instance()), snapshot::now_ms());
        let json = serde_json::to_vec(&report).map_err(|error| Error::failed("json", error.to_string()))?;
        Ok(Reply::Value(Val::Bytes(json)))
    })
}

v2_sdk::export_module!(Pulse);
