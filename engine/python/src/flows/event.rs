//! One `@event` type: its settings and its channels, one for each tenant.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_flow::{Hub, Setting};
use v2_schema::Type;

use crate::bridge::promise::Promise;
use crate::declare::Builder;

/// The most bytes of one event as JSON.
pub(crate) const ITEM_MAX: usize = 64 * 1024 - 16;
/// The most tenants that one event type has a channel for.
const TENANTS: usize = 10_000;
/// Fewer where events are stored without a reader (`keep`, `latest`), and each
/// holds less: 256 MiB at the worst.
const TENANTS_KEPT: usize = 1_000;

/// One event as it was sent: the object for Python, and its JSON for clients,
/// written once for all of them.
pub(crate) struct Item {
    /// None: a stored event that no longer fits its type.
    pub object: Option<Py<PyAny>>,
    pub json: Bytes,
    /// The order of a stored event of a durable type; 0 for the others.
    pub place: i64,
    /// The id of a stored event, the `id:` of a server-sent event.
    pub id: Option<Box<str>>,
}

/// What a `durable=True` type has besides: its events are stored by the module
/// `events`.
pub(crate) struct Durable {
    /// The field of `key=`.
    pub key: Option<String>,
    /// How a stored event becomes an object again.
    pub input: Type,
    pub builder: Builder,
}

/// None is the one channel of a `shared=True` type.
pub(crate) type Key = Option<Arc<str>>;
pub(crate) type Channels = Hub<Key, Item, Why>;
/// Why a flow failed: the exception of a `@state` run. Events never fail.
pub(crate) type Why = Py<PyAny>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Settings {
    pub keep: usize,
    pub latest: bool,
    pub shared: bool,
    pub local: bool,
}

fn channels(settings: Settings) -> Channels {
    // A request holds 1,024 events at most and delivers them in one go.
    let stored = settings.keep > 0 || settings.latest;
    let (tenants, bytes) = match stored {
        true => (TENANTS_KEPT, 1 << 18),
        false => (TENANTS, 1 << 20),
    };
    let mut setting = Setting::default()
        .buffer(1024)
        .readers(1024)
        .bytes(bytes, |item: &Item| item.json.len())
        .keep(settings.keep);
    if settings.latest {
        // Equal JSON is an equal value. No Python is asked on a reader's thread.
        setting = setting.latest();
    }
    Hub::new(setting, tenants)
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.json == other.json
    }
}

pub(crate) struct Event {
    pub name: String,
    pub durable: Option<Durable>,
    pub class: Py<PyType>,
    /// What its JSON holds, also of an object of another class in a field.
    pub promise: Option<Promise>,
    pub settings: Settings,
    /// Somebody injects `Send` of it.
    pub sent: AtomicBool,
    /// Somebody injects `Flow` of it.
    pub read: AtomicBool,
    /// The channels, and whether they were closed by a stop.
    open: Mutex<(Channels, bool)>,
}

impl Event {
    pub fn new(
        name: String,
        class: Py<PyType>,
        promise: Option<Promise>,
        settings: Settings,
        durable: Option<Durable>,
    ) -> Self {
        Self {
            name,
            durable,
            class,
            promise,
            settings,
            sent: AtomicBool::new(false),
            read: AtomicBool::new(false),
            open: Mutex::new((channels(settings), false)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, (Channels, bool)> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn channels(&self) -> Channels {
        self.lock().0.clone()
    }

    fn close(&self) {
        let mut open = self.lock();
        open.1 = true;
        let channels = open.0.clone();
        drop(open);
        // Not locked: this wakes the readers, and they run Python.
        channels.close_all();
    }

    fn reopen(&self) {
        let mut open = self.lock();
        if open.1 {
            *open = (channels(self.settings), false);
        }
    }
}

/// The event types that an app sends or reads.
pub(crate) struct Events(pub Vec<Arc<Event>>);

impl Events {
    /// At the start of the app, also a second one in the same process.
    pub fn open(&self) {
        self.0.iter().for_each(|event| event.reopen());
    }

    /// At the stop: readers get what they hold, then the normal end.
    pub fn close(&self) {
        self.0.iter().for_each(|event| event.close());
    }

    /// Whether the app sends one that is stored (`durable=True`), and whether
    /// it reads one.
    pub fn stored(&self) -> (bool, bool) {
        let stored = || self.0.iter().filter(|event| event.durable.is_some());
        let sends = stored().any(|event| event.sent.load(Relaxed));
        (sends, stored().any(|event| event.read.load(Relaxed)))
    }

    /// A type that somebody sends and nobody reads, or the other way round.
    pub fn unused(&self) -> impl Iterator<Item = String> {
        let inside = self.0.iter().filter(|event| event.durable.is_none());
        inside.filter_map(|event| {
            let (sent, read) = (event.sent.load(Relaxed), event.read.load(Relaxed));
            let name = &event.name;
            match (sent, read) {
                (true, false) => Some(format!(
                    "Send[{name}] is injected, but nothing injects Flow[{name}]: nobody gets these events"
                )),
                (false, true) => Some(format!(
                    "Flow[{name}] is injected, but nothing injects Send[{name}]: no event ever comes"
                )),
                _ => None,
            }
        })
    }

    /// What several workers cannot serve.
    pub fn refused_with(&self, workers: u64) -> Option<String> {
        // Stored events reach every worker: the table is looked at.
        let mut inside = self.0.iter().filter(|event| event.durable.is_none());
        let event = inside.find(|event| !event.settings.local)?;
        (workers > 1).then(|| {
            let name = &event.name;
            format!(
                "vector.toml [server]: workers = {workers}, but the event {name} reaches only the \
                 readers of the same worker. Set workers = 1, or write @event(local=True) on {name} \
                 if each worker has its own."
            )
        })
    }
}
