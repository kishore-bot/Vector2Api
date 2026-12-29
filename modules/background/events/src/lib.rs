//! Events that are stored with the data of the app: the module `events`.
//!
//! A command stores an event in its own transaction (`events.add/1`). After the
//! commit, each process looks for new events, gives them a **place** (the order in
//! which they became visible) and makes one delivery for each listener, all in one
//! transaction that holds one counter row. So a live reader that reads after a
//! place never skips an event of a slow transaction.
//!
//! What holds:
//! - an event is stored with the data of its command or not at all;
//! - every listener gets every event of its type at least once: after a crash or a
//!   lost lease it may get it twice, with the same event id;
//! - a listener has its own places, retries and dead events, so a slow or failing
//!   one never holds up another;
//! - order: none. With `key=`, events with equal key and tenant reach one listener
//!   one after the other. A dead event frees its key; a dead event that is retried
//!   by hand may run after later ones;
//! - `concurrency` of a listener is counted in each worker process;
//! - a listener that is added later gets only events that get their place after
//!   its code runs everywhere (a process that still runs the old code places the
//!   events without it);
//! - the data of an event is never logged and never listed.

mod cloud;
mod combine;
mod command;
mod core;
mod duration;
mod external;
mod ids;
mod live;
mod publish;
mod registry;
mod run;
mod sequence;
mod settings;
mod state;
mod store;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::EventSettings;

/// The tables and functions, for the tests of the module.
#[doc(hidden)]
pub fn schema() -> Result<(), v2_sdk::Error> {
    v2_db_use::Schema::new("events", &store::tables(), &store::functions()).map(drop)
}

pub struct Events;

impl Module for Events {
    type Settings = EventSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "events";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("events.open/1", publish::open),
        Service::later("events.add/1", publish::add),
        Service::flow("events.tail/1", live::tail).buffer(64),
        Service::later("events.read/1", live::read),
        Service::later("events.command/1", command::command),
        Service::later("events.load/1", run::load),
        Service::later("events.ready/1", run::ready),
        Service::later("events.publish/1", publish::publish),
        Service::later("events.take/1", external::take),
        Service::later("events.finish/1", external::finish),
    ];

    fn open(settings: EventSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Events);
