//! What a module declares: its name, its settings, its services and how it opens.

#[cfg(feature = "async")]
use crate::call::Call;
#[cfg(feature = "async")]
use crate::call::Work;
use crate::args::Args;
use crate::error::Error;
use crate::host::Host;
use crate::reply::Reply;

/// The settings of a module, read from `vector.toml` by the engine. They arrive as
/// one list of `[key, value]` pairs; a table or array value comes as its TOML text.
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
}

/// A sync service. It answers at once, with the result of the function.
pub(crate) type NowFn<I> = fn(&I, Args<'_>) -> Result<Reply, Error>;

/// An async service. It gets its call and returns the work to run on the thread.
#[cfg(feature = "async")]
pub(crate) type LaterFn<I> = fn(Call<I>) -> Work;

pub(crate) enum Run<I> {
    Now(NowFn<I>),
    #[cfg(feature = "async")]
    Later(LaterFn<I>),
}

/// One service of a module. Its name is the one that other modules ask for.
pub struct Service<I> {
    pub(crate) name: &'static str,
    pub(crate) run: Run<I>,
}

impl<I> Service<I> {
    /// A sync service with name and version, for example `csv.read/1`.
    #[must_use]
    pub const fn now(name: &'static str, run: NowFn<I>) -> Self {
        Self { name, run: Run::Now(run) }
    }

    /// An async service. Its work runs on the thread of the instance, and it may
    /// ask other modules with `call.host().ask(...)`.
    #[cfg(feature = "async")]
    #[must_use]
    pub const fn later(name: &'static str, run: LaterFn<I>) -> Self {
        Self { name, run: Run::Later(run) }
    }

    /// The name, for example `csv.read/1`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    #[cfg(feature = "async")]
    pub(crate) fn is_later(&self) -> bool {
        matches!(self.run, Run::Later(_))
    }
}

/// A service of another module, found once with [`Host::find`]. Keep it and use
/// it for every call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remote(pub(crate) u32);
