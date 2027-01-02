//! The module `payments`: agents pay for a call, with x402 version 2 (HTTP 402)
//! and, when set, AP2 payment mandates. Python only declares it
//! (`vector2.payments`).
//!
//! What holds:
//! - a payment is stored, unique in the database, before the method runs, so it
//!   is used once also with several workers and after a crash;
//! - price, receiver, token, network and time are checked against the settings;
//! - the answer is stored before the money moves, and the same payment for the
//!   same call gets it again;
//! - a settlement that nobody confirmed is never asked for again;
//! - no private key is needed to receive, and `release` refuses a test network.

mod person;
mod retention;
mod ap2;
mod call;
mod core;
mod db;
mod errors;
mod facilitator;
mod flow;
mod payment;
mod repo;
mod request;
mod service;
mod settings;
mod store;
mod stuck;
mod tickets;
mod wire;
mod work;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::PaySettings;

/// The module.
pub struct Payments;

impl Module for Payments {
    type Settings = PaySettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "payments";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("payments.before/1", service::before),
        Service::later("payments.after/1", service::after),
        Service::later("payments.load/1", service::load),
        Service::later("payments.ready/1", service::ready),
        Service::later("payments.person_export/1", person::export),
        Service::later("payments.person_erase/1", person::erase),
    ];

    fn open(settings: PaySettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Payments);
