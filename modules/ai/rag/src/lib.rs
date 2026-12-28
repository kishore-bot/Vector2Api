//! The module `rag`: answers from the app's own documents, with sources, on
//! PostgreSQL with pgvector. Python only declares it (`vector2.rag`).
//!
//! What holds:
//! - every text in the database names the tenant of the verified caller, or of a
//!   stored row. No tenant is refused;
//! - a document is replaced in one transaction, and only by a higher version. The
//!   same content is never embedded twice;
//! - the vectors are made before the transaction, with a limit on how many calls
//!   run at once;
//! - text of a document is data. It goes to the model as quoted JSON, never as an
//!   instruction, and never to a log;
//! - a source of an answer counts only when the answer cites it.

mod person;
mod answer;
mod chunk;
mod cite;
mod core;
mod embed;
mod errors;
mod limits;
mod plan;
mod put;
mod queue;
mod quote;
mod search;
mod service;
mod settings;
mod start;
mod store;
mod vector;
mod whole;
mod words;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::RagSettings;

/// The module.
pub struct Rag;

impl Module for Rag {
    type Settings = RagSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "rag";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("rag.put/1", service::put),
        Service::later("rag.remove/1", service::remove),
        Service::later("rag.search/1", service::search),
        Service::later("rag.context/1", service::context),
        Service::later("rag.text/1", service::text),
        Service::later("rag.answer/1", service::answer),
        Service::now("rag.sources/1", service::sources),
        Service::later("rag.load/1", start::load),
        Service::later("rag.ready/1", start::ready),
        Service::later("rag.person_export/1", person::export),
        Service::later("rag.person_erase/1", person::erase),
    ];

    fn open(settings: RagSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Rag);
