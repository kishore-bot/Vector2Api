//! The instance of the module.

use std::sync::Arc;

use v2_db_use::Store;
use v2_sdk::{Ask, Error, Host, Level};

use crate::ap2::Key;
use crate::facilitator::Https;
use crate::settings::PaySettings;
use crate::store;
use crate::tickets::Tickets;

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: PaySettings,
    pub(crate) net: Option<Https>,
    pub(crate) mandates: Option<Key>,
    pub(crate) works: Ask,
    /// The paid calls whose handler runs now.
    pub(crate) tickets: Arc<Tickets>,
    host: Host,
}

pub(crate) type Shared = Arc<Core>;

impl Core {
    pub(crate) fn open(settings: PaySettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let store = Store::open(uses, 0, &settings.database, "payments", &store::tables(), &store::functions())?;
        let net = if settings.on() {
            Some(Https::new(&settings.facilitator, &settings.facilitator_token, settings.timeout)?)
        } else {
            None
        };
        let mandates =
            if settings.ap2_key.is_empty() { None } else { Some(Key::from_pem(&settings.ap2_key)?) };
        Ok(Self {
            store,
            net,
            mandates,
            works: uses.ask(4)?,
            tickets: Arc::default(),
            settings,
            host: *host,
        })
    }

    /// Never given a payment, a signature or a key.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}
