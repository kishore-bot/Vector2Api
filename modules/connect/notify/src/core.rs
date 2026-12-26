//! The instance of the module.

use std::sync::Arc;

use tokio::sync::OnceCell;
use v2_db_use::Store;
use v2_sdk::{Ask, Error, Host, Level, Reply, Val};

use crate::errors::{invalid, odd};
use crate::send::Ways;
use crate::settings::NotifySettings;
use crate::store;

/// The places in `uses` of module.toml.
const JOBS: usize = 4;
const MAIL: usize = 8;
const HOOKS: usize = 9;

#[derive(Clone, Copy)]
pub(crate) struct Mail {
    pub(crate) open: Ask,
    pub(crate) put: Ask,
    pub(crate) take: Ask,
    pub(crate) finish: Ask,
    pub(crate) send: Ask,
}

#[derive(Clone, Copy)]
pub(crate) struct Hooks {
    pub(crate) open: Ask,
    pub(crate) send: Ask,
}

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: NotifySettings,
    /// `None` when `mail` or `jobs` is not in the app.
    pub(crate) mail: Option<Mail>,
    pub(crate) hooks: Option<Hooks>,
    host: Host,
    pub(crate) started: OnceCell<()>,
}

pub(crate) type Shared = Arc<Core>;

impl Core {
    pub(crate) fn open(settings: NotifySettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let store =
            Store::open(uses, 0, &settings.database, "notify", &store::tables(), &store::functions())?;
        let job = |at: usize| uses.maybe_ask(JOBS + at);
        let mail = match (job(0)?, job(1)?, job(2)?, job(3)?, uses.maybe_ask(MAIL)?) {
            (Some(open), Some(put), Some(take), Some(finish), Some(send)) => {
                Some(Mail { open, put, take, finish, send })
            }
            _ => None,
        };
        let hooks = match (uses.maybe_ask(HOOKS)?, uses.maybe_ask(HOOKS + 1)?) {
            (Some(open), Some(send)) => Some(Hooks { open, send }),
            _ => None,
        };
        let core = Self { store, mail, hooks, settings, host: *host, started: OnceCell::new() };
        core.there(core.settings.ways)?;
        Ok(core)
    }

    /// A way whose module is not there is refused, never silently dropped.
    pub(crate) fn there(&self, ways: Ways) -> Result<(), Error> {
        if ways.mail && self.mail.is_none() {
            return Err(invalid("add the modules mail and jobs to use the way mail"));
        }
        if ways.webhook && self.hooks.is_none() {
            return Err(invalid("add the module webhooks to use the way webhook"));
        }
        Ok(())
    }

    /// The other rows of one notification must be in the database of this one.
    pub(crate) async fn same_database(&self, open: Ask, section: &str) -> Result<(), Error> {
        let Reply::Value(Val::Text(entry)) = open.ask(Val::list([])).await? else {
            return Err(odd("jobs.open/1 or webhooks.open/1"));
        };
        if entry == self.settings.database {
            Ok(())
        } else {
            Err(invalid(format!("set [notify] database and [{section}] database to the same entry")))
        }
    }

    /// Never given an address or a text.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}
