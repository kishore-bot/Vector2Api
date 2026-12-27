//! The module `notify`: one call that reaches a user in the ways that the user
//! chose for that kind of message: a row that the website shows ("site"), a mail
//! ("mail") and the webhooks of the tenant ("webhook"). Python only declares it.
//!
//! What holds:
//! - one call with one `key` notifies a user once;
//! - a user gets at most `per_hour` notifications in an hour;
//! - the row, the mail job and the webhook event are stored in one transaction,
//!   the one of the `@command` when there is one;
//! - a mail that ends as `relay_unknown` is not tried again. A crash between the
//!   send and the end of its job can still repeat a mail: at least once.
//!
//! SMS and push are not in this module: choosing them is refused.

mod core;
mod db;
mod errors;
mod mail;
mod person;
mod send;
mod service;
mod settings;
mod store;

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
        Service::later("notify.load/1", service::load),
        Service::later("notify.ready/1", service::ready),
        Service::later("notify.person_export/1", person::export),
        Service::later("notify.person_erase/1", person::erase),
    ];

    fn open(settings: NotifySettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Notify);
