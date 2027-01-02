//! The module `ai`: one door to language models (OpenAI, Anthropic, Gemini), with
//! quotas, prices, limits, redaction and a circuit breaker. Python only declares it
//! (`vector2.ai`); all the work is here.
//!
//! Services: `ai.chat/1`, `ai.stream/1` (a flow of texts), `ai.embed/1`, and for
//! modules at their start `ai.embedding/1` and `ai.input/1`. The asker is
//! the engine's caller cell (`[handle, tenant, user, permissions]` or NULL for a job).
//!
//! Limits in this worker are counted in memory: each worker counts for itself. The
//! durable ledger is a later part. Keys come from the vault only and never reach a
//! log or an error text.

mod answer;
mod call;
mod cells;
mod error;
mod gateway;
mod pairs;
mod prepare;
mod profile;
mod quota;
mod redact;
mod restore;
mod secret;
mod send;
mod service;
mod settings;
mod speech;
mod spent;
mod stream_run;
mod streams;
mod upstream;
mod wire;
#[cfg(test)]
mod tests;

// The wire forms of the providers, shared with the advisor.
pub(crate) use v2_llm::{self as provider, kind, plan};

pub use gateway::Gateway;
pub use settings::GatewaySettings;

use v2_sdk::{Error, Host, Module, Service};

/// The module. Its settings are the profiles; its instance is the shared gateway.
pub struct Ai;

impl Module for Ai {
    type Settings = GatewaySettings;
    type Instance = Gateway;

    const NAME: &'static str = "ai";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // More than the provider calls of one worker: asks wait here for their turn.
    const RUNNING: usize = 1536;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<Gateway>] = &[
        Service::later("ai.chat/1", service::chat),
        Service::flow("ai.stream/1", service::stream),
        Service::later("ai.embed/1", service::embed),
        Service::now("ai.embedding/1", service::embedding),
        Service::now("ai.input/1", service::input),
    ];

    fn open(settings: GatewaySettings, host: &Host) -> Result<Gateway, Error> {
        Gateway::new(settings, *host)
    }
}

v2_sdk::export_module!(Ai);
