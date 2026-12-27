//! What a module declares: its name, its settings, its services and how it opens.

use crate::args::Args;
#[cfg(feature = "async")]
use std::sync::Arc;

#[cfg(feature = "async")]
use crate::ask::AsyncHost;
#[cfg(feature = "async")]
use crate::call::{Call, Work};
#[cfg(feature = "async")]
use crate::flow::Out;
use crate::error::Error;
use crate::host::Host;
use crate::reply::Reply;

/// The settings of a module, read from `vector.toml` by the engine. They arrive as
/// one list of `[key, value]` pairs. An array comes as a list, a table as its TOML
/// text. [`settings`](crate::settings) has the readers.
pub trait Settings: Sized {
    /// Reads the settings. A wrong value is refused with a message that says what
    /// to change.
    fn parse(args: Args<'_>) -> Result<Self, Error>;
}

/// For a module without settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoSettings;

impl Settings for NoSettings {
    fn parse(_args: Args<'_>) -> Result<Self, Error> {
        Ok(Self)
    }
}

/// A module. The engine calls `check` once, `open` once per instance, the services
/// as they are asked for, and `close` and `free` at the end.
pub trait Module: Sized + Send + Sync + 'static {
    type Settings: Settings;
    /// What `open` makes. Shared by all calls, so it needs `Sync`.
    type Instance: Send + Sync + 'static;

    /// The install name, for example `csv`.
    const NAME: &'static str;
    /// The version of the module. It is shown in the log.
    const RELEASE: &'static str;
    /// How many async calls run at once on the thread of one instance.
    const RUNNING: usize = 64;
    /// How many async calls may wait for a free slot. More are refused as busy.
    const WAITING: usize = 4096;
    /// The services of the module, in the order that `Remote` numbers them.
    const SERVICES: &'static [Service<Self::Instance>];

    /// Checks the settings. It opens nothing, so `vector2 check` may call it.
    fn check(_settings: &Self::Settings) -> Result<(), Error> {
        Ok(())
    }

    /// Makes an instance. It must not block: it answers the open call as soon as
    /// it returns. `host` is used here to find other services.
    fn open(settings: Self::Settings, host: &Host) -> Result<Self::Instance, Error>;

    /// Work of the module's own, such as a loop that collects. It runs on the thread
    /// of the instance from the open until the close, which drops it. Only a module
    /// with an async service has that thread.
    #[cfg(feature = "async")]
    fn start(_instance: Arc<Self::Instance>, _host: AsyncHost) -> Option<Work> {
        None
    }
}

/// A sync service. It answers at once, with the result of the function.
pub(crate) type NowFn<I> = fn(&I, Args<'_>) -> Result<Reply, Error>;

/// An async service. It gets its call and returns the work to run on the thread.
#[cfg(feature = "async")]
pub(crate) type LaterFn<I> = fn(Call<I>) -> Work;

/// A service that gives many items. Its work sends them into the flow.
#[cfg(feature = "async")]
pub(crate) type FlowFn<I> = fn(Call<I>, Out) -> Work;

pub(crate) enum Run<I> {
    Now(NowFn<I>),
    #[cfg(feature = "async")]
    Later(LaterFn<I>),
    #[cfg(feature = "async")]
    Flow(FlowFn<I>),
}

/// One service of a module. Its name is the one that other modules ask for.
pub struct Service<I> {
    pub(crate) name: &'static str,
    pub(crate) run: Run<I>,
    /// Items of a flow that wait for the reader.
    #[cfg_attr(not(feature = "async"), allow(dead_code))]
    pub(crate) buffer: usize,
}

/// The items that a flow holds when a service says nothing else.
const BUFFER: usize = 8;

impl<I> Service<I> {
    /// A sync service with name and version, for example `csv.read/1`.
    #[must_use]
    pub const fn now(name: &'static str, run: NowFn<I>) -> Self {
        Self { name, run: Run::Now(run), buffer: BUFFER }
    }

    /// An async service. Its work runs on the thread of the instance, and it may
    /// ask other modules with `call.host().ask(...)`.
    #[cfg(feature = "async")]
    #[must_use]
    pub const fn later(name: &'static str, run: LaterFn<I>) -> Self {
        Self { name, run: Run::Later(run), buffer: BUFFER }
    }

    /// A service that gives many items, such as `ai.stream/1`. `run` makes the
    /// work; the work sends the items with [`Out::send`], which waits while the
    /// reader is behind. When the work returns `Ok` the flow ends; when it
    /// returns an error, the reader gets the items before it and then the error.
    /// When the reader stops, the work is dropped at its next wait.
    #[cfg(feature = "async")]
    #[must_use]
    pub const fn flow(name: &'static str, run: FlowFn<I>) -> Self {
        Self { name, run: Run::Flow(run), buffer: BUFFER }
    }

    /// How many items of this flow may wait for the reader: 8 when not said, 256
    /// at most. Whatever the number, they hold 1 MiB at most together; one
    /// larger item goes through alone, up to 16 MiB.
    #[must_use]
    pub const fn buffer(mut self, items: usize) -> Self {
        self.buffer = items;
        self
    }

    /// The name, for example `csv.read/1`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Whether the service needs the thread of the instance.
    #[cfg(feature = "async")]
    pub(crate) fn needs_thread(&self) -> bool {
        !matches!(self.run, Run::Now(_))
    }

    pub(crate) fn kind(&self) -> u32 {
        match self.run {
            #[cfg(feature = "async")]
            Run::Flow(_) => v2_abi::service_kind::FLOW,
            _ => v2_abi::service_kind::CALL,
        }
    }
}

/// A service of another module, found once with [`Host::find`]. Keep it and use
/// it for every call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remote(pub(crate) u32);
