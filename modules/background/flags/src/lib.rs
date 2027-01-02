//! Typed flags with a memory-only read path and one durable audit record per change.

mod admin;
mod cache;
mod person;
mod settings;
mod stale;
mod store;
mod tables;

use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Call, Error, Host, Level, Module, Reply, Service, Val, Work};

use cache::Cache;
use stale::Stale;
use settings::{Config, Defaults};
use store::DbStore;

pub struct Flags;

pub struct State {
    config: Config,
    store: DbStore,
    defaults: OnceLock<Defaults>,
    cache: Cache,
    host: Host,
}

impl Module for Flags {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "flags";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("flags.load/1", load),
        Service::now("flags.declare/1", declare),
        Service::later("flags.ready/1", ready),
        Service::now("flags.check/1", check),
        Service::now("flags.age/1", age),
        Service::later("flags.manage/1", admin::manage),
        Service::later("flags.person_export/1", person::export),
        Service::later("flags.person_erase/1", person::erase),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let store = DbStore::open(host, &config.database, config.namespace.clone())?;
        Ok(Arc::new(State {
            config, store, defaults: OnceLock::new(), cache: Cache::default(), host: *host,
        }))
    }
}

v2_sdk::export_module!(Flags);

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn unavailable() -> Error {
    Error::refused("E_UNAVAILABLE", "feature flags are temporarily unavailable")
}

fn load(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        call.instance().store.inner.load().await?;
        Ok(Reply::Nothing)
    })
}

fn declare(state: &Arc<State>, args: Args<'_>) -> Result<Reply, Error> {
    let fields = args.list(0)?;
    if args.len() != 1 || fields.len() > 256 {
        return Err(invalid("declare at most 256 feature flags"));
    }
    let mut items = Vec::with_capacity(fields.len());
    for i in 0..fields.len() {
        let field = fields.list(i)?;
        let value = field.bool(1).map_or_else(|_| field.int(1).map(Val::Int), |value| Ok(Val::Bool(value)))?;
        if field.len() != 2 {
            return Err(invalid("declare each flag with a name and default"));
        }
        items.push((field.text(0)?.to_owned(), value));
    }
    let defaults = state.config.declare(items)?;
    state.defaults.set(defaults).map_err(|_| invalid("declare flags once at startup"))?;
    Ok(Reply::Nothing)
}

fn ready(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let defaults = state.defaults.get().ok_or_else(|| invalid("inject a class marked @flags before starting"))?;
        state.store.initialize().await?;
        state.cache.refresh(&state.store, defaults).await?;
        call.background(renew(Arc::clone(state)))?;
        Ok(Reply::Nothing)
    })
}

async fn renew(state: Arc<State>) {
    let Some(defaults) = state.defaults.get() else { return };
    let interval = state.config.refresh;
    // Many overrides are read in pages: a short interval must not cut that off.
    let limit = (interval * 2).max(std::time::Duration::from_secs(5));
    let mut warned = false;
    let mut stale = Stale::default();
    loop {
        tokio::time::sleep(interval).await;
        let refreshed = tokio::time::timeout(limit, state.cache.refresh(&state.store, defaults)).await;
        let failed = !matches!(refreshed, Ok(Ok(())));
        if failed && !warned {
            state.host.log(Level::Warn, "flags: cannot refresh. The last verified snapshot stays available.");
        }
        warned = failed;
        if let Some(text) = stale.after(failed, std::time::Duration::from_secs_f64(state.cache.age().unwrap_or(0.0))) {
            state.host.log(Level::Warn, &text);
        }
    }
}

fn check(state: &Arc<State>, args: Args<'_>) -> Result<Reply, Error> {
    let defaults = state.defaults.get().ok_or_else(unavailable)?;
    let caller = args.list(0).map_err(|_| Error::refused("E_FORBIDDEN", "flags require a verified tenant"))?;
    let enabled = state.cache.enabled(defaults, caller.text(1)?, caller.text(2)?, args.text(1)?)?;
    Ok(Val::Bool(enabled).into())
}

fn age(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    Ok(Val::Float(state.cache.age()?).into())
}
