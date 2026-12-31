//! The module `webhooks`: signed calls out (Standard Webhooks) and in (`@webhook`
//! for Stripe, GitHub, Standard Webhooks and senders of the app's own). Python
//! only declares (`vector2.webhooks`).
//!
//! What holds:
//! - an event and the jobs that deliver it are stored in one transaction, the one
//!   of the `@command` when there is one;
//! - delivery is at least once: after a crash the same event is sent again with
//!   the same `webhook-id`;
//! - the address of an endpoint is checked when it is added and again by the
//!   client at every delivery: HTTPS, public addresses only, no redirect;
//! - a secret is shown once, stored sealed and never written to a log;
//! - an incoming call is checked over its raw bytes before anything reads them,
//!   every refusal of a signature gives the same answer, an event is stored once
//!   with its job, and its method runs at least once.

mod address;
mod core;
mod db;
mod deliver;
mod errors;
mod incoming;
/// The address rule of the outgoing client, from its own source file, so that
/// the check at `add` cannot differ from the check at delivery.
#[path = "../../client/src/address.rs"]
mod public_address;
mod net;
mod person;
mod repo;
mod runner;
mod seal;
mod service;
mod settings;
mod sign;
mod store;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::service::{endpoints, inbox, send, senders, start};
use crate::settings::HookSettings;

/// The module.
pub struct Webhooks;

impl Module for Webhooks {
    type Settings = HookSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "webhooks";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("webhooks.open/1", send::open),
        Service::later("webhooks.send/1", send::send),
        Service::later("webhooks.test/1", send::test),
        Service::later("webhooks.dead/1", send::dead),
        Service::later("webhooks.retry/1", send::retry),
        Service::later("webhooks.add/1", endpoints::add),
        Service::later("webhooks.list/1", endpoints::list),
        Service::later("webhooks.change/1", endpoints::change),
        Service::later("webhooks.remove/1", endpoints::remove),
        Service::later("webhooks.rotate/1", endpoints::rotate),
        Service::later("webhooks.add_sender/1", senders::add),
        Service::later("webhooks.senders/1", senders::list),
        Service::later("webhooks.remove_sender/1", senders::remove),
        Service::later("webhooks.rotate_sender/1", senders::rotate),
        Service::later("webhooks.http/1", inbox::http),
        Service::now("webhooks.paths/1", inbox::paths),
        Service::later("webhooks.load/1", start::load),
        Service::later("webhooks.person_export/1", person::export),
        Service::later("webhooks.person_erase/1", person::erase),
        Service::later("webhooks.ready/1", start::ready),
    ];

    fn open(settings: HookSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Webhooks);
