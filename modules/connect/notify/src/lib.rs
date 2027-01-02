//! The module `notify`: one call that reaches a user in the ways that the user
//! chose for that kind of message: a row that the website shows ("site"), a mail
//! ("mail"), the webhooks of the tenant ("webhook"), a text message ("sms", by
//! Twilio) and a push ("push", by Firebase). Python only declares it.
//!
//! What holds:
//! - one call with one `key` notifies a user once;
//! - a user gets at most `per_hour` notifications in an hour, a tenant at most
//!   `sms_per_hour` text messages and `push_per_hour` pushes;
//! - the row, the jobs and the webhook event are stored in one transaction, the
//!   one of the `@command` when there is one;
//! - a mail that ends as `relay_unknown` is not tried again. A crash between the
//!   send and the end of its job can still repeat a mail: at least once;
//! - an SMS or a push is claimed before the provider is called, and is never sent
//!   again when the provider may have it: at most once;
//! - the job holds only the id of the delivery. A mail job of an earlier release
//!   holds the mail itself; it is sent only while its notice is there.

mod core;
mod db;
mod errors;
mod gateways;
mod kept;
mod mail;
mod outbox;
mod person;
mod provider;
mod queue;
mod receivers;
mod send;
mod service;
mod settings;
mod store;
mod ways;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::NotifySettings;

/// The module.
pub struct Notify;

impl Module for Notify {
    type Settings = NotifySettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "notify";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("notify.open/1", service::open),
        Service::later("notify.send/1", service::send),
        Service::later("notify.choose/1", service::choose),
        Service::later("notify.choice/1", service::choice),
        Service::later("notify.inbox/1", service::inbox),
        Service::later("notify.read/1", service::read),
        Service::later("notify.refused/1", service::refused),
        Service::later("notify.load/1", service::load),
        Service::later("notify.ready/1", service::ready),
        Service::later("notify.person_export/1", person::export),
        Service::later("notify.person_erase/1", person::erase),
        Service::later("notify.sent/1", kept::sent),
    ];

    fn open(settings: NotifySettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Notify);
