//! The module: its instance, `mqtt.load/1` and `mqtt.ready/1`.

use std::sync::{Arc, OnceLock};

use tokio::sync::OnceCell;
use v2_brokers::Core;
use v2_sdk::{Ask, Call, Error, Host, Module, Reply, Service, Val, Work};

use crate::Mqtt;
use crate::declare::{self, Declared};
use crate::intake::Methods;
use crate::plan::Plan;
use crate::runner;
use crate::settings::MqttSettings;

/// The places in `uses` of module.toml, after the eight of the brokers.
const JOBS: usize = 8;
const WORKS: usize = 12;
const WORK: usize = 13;

/// The name of the jobs of this module.
pub(crate) const HANDLE: &str = "mqtt/handle";
const OLD_ENGINE: &str = "this engine does not run marked methods. Update vector2api";

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave another form. Update vector2api"))
}

/// The services of the module `jobs`.
#[derive(Clone, Copy)]
pub(crate) struct Jobs {
    pub(crate) open: Ask,
    pub(crate) put: Ask,
    pub(crate) take: Ask,
    pub(crate) finish: Ask,
}

impl Jobs {
    /// One job of this module, in the transaction when there is one. Gives its id.
    pub(crate) async fn put(
        &self,
        tenant: &str,
        input: Vec<u8>,
        retries: i64,
        after: i64,
        transaction: Option<i64>,
    ) -> Result<String, Error> {
        // [name, input, after, key, tenant, user, permissions, retries, priority, transaction]
        let job = Val::list([
            Val::from(HANDLE),
            Val::Bytes(input),
            if after > 0 { Val::Int(after) } else { Val::Null },
            Val::Null,
            if tenant.is_empty() { Val::Null } else { Val::from(tenant) },
            Val::Null,
            Val::list([]),
            Val::Int(retries),
            Val::Int(0),
            transaction.map_or(Val::Null, Val::Int),
        ]);
        match self.put.ask(job).await? {
            Reply::Value(Val::Text(id)) => Ok(id),
            _ => Err(odd("jobs.put/1")),
        }
    }
}

/// The `@on_message` methods, once they were read.
#[derive(Default)]
pub(crate) struct Planned(OnceLock<Result<Plan, String>>);

impl Planned {
    pub(crate) fn plan(&self) -> Option<&Plan> {
        self.0.get().and_then(|made| made.as_ref().ok())
    }
}

pub struct App {
    pub(crate) core: Arc<Core<Mqtt>>,
    pub(crate) planned: Arc<Planned>,
    pub(crate) jobs: Jobs,
    pub(crate) work: Option<Ask>,
    works: Option<Ask>,
    /// Kept for the plan, which needs the methods.
    pub(crate) settings: MqttSettings,
    started: OnceCell<()>,
}

impl App {
    /// The outer error: the engine cannot say. The inner one: a method is
    /// declared wrongly.
    async fn declared(&self) -> Result<Result<Vec<Declared>, String>, Error> {
        let works = self.works.ok_or_else(|| Error::refused("unavailable", OLD_ENGINE))?;
        match works.ask(Val::list([Val::from("mqtt")])).await? {
            Reply::Value(value) => Ok(declare::read(value)),
            _ => Err(odd("engine.works/1")),
        }
    }

    fn plan(&self, declared: Result<Vec<Declared>, String>) {
        let made = declared.and_then(|declared| Plan::build(declared, &self.settings));
        let _ = self.planned.0.set(made);
    }

    /// The jobs must be in the database of the ids, or "both or neither" is false.
    async fn same_database(&self) -> Result<(), Error> {
        let Reply::Value(Val::Text(entry)) = self.jobs.open.ask(Val::list([])).await? else {
            return Err(odd("jobs.open/1"));
        };
        if entry == self.core.config().database {
            Ok(())
        } else {
            Err(Error::refused("not_ready", "set [mqtt] database and [jobs] database to the same entry"))
        }
    }
}

/// `prepare`: the table reaches the database module, and the methods are planned.
fn load(call: Call<Arc<App>>) -> Work {
    let app = Arc::clone(call.instance());
    Box::pin(async move {
        app.core.load().await?;
        match app.declared().await {
            // A wrong method is kept, not raised: `vector2 migrate` runs `prepare`
            // too. A server start raises it.
            Ok(declared) => app.plan(declared),
            // The engine cannot say. `ready` looks again.
            Err(error) if error.code() == "unavailable" => {}
            Err(error) => return Err(error),
        }
        Ok(Reply::Nothing)
    })
}

/// `ready`: before the port is open. A broker that is down does not stop the start.
fn ready(call: Call<Arc<App>>) -> Work {
    Box::pin(async move {
        let app = Arc::clone(call.instance());
        if app.planned.0.get().is_none() {
            app.plan(app.declared().await?);
        }
        if let Some(Err(why)) = app.planned.0.get() {
            return Err(Error::refused("E_VALIDATION", why.clone()));
        }
        app.core.load().await?;
        app.same_database().await?;
        let methods = app.planned.plan().is_some_and(|plan| !plan.filters().is_empty());
        if methods {
            if app.work.is_none() {
                return Err(Error::refused("unavailable", OLD_ENGINE));
            }
            let taking = Methods { planned: Arc::clone(&app.planned), jobs: app.jobs, retries: app.settings.retries };
            app.core.set_intake(Box::new(taking));
        }
        app.core.start(&call).await?;
        if app.started.set(()).is_ok() && methods {
            let (app, host) = (Arc::clone(&app), call.host().clone());
            call.background(async move { runner::serve(app, host.stopping()).await })?;
        }
        Ok(Reply::Nothing)
    })
}

pub struct MqttModule;

impl Module for MqttModule {
    type Settings = MqttSettings;
    type Instance = Arc<App>;

    const NAME: &'static str = "mqtt";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<App>>] =
        &[Service::later("mqtt.load/1", load), Service::later("mqtt.ready/1", ready)];

    fn open(settings: MqttSettings, host: &Host) -> Result<Arc<App>, Error> {
        let uses = host.uses();
        let core = Arc::new(Core::open(settings.config.clone(), host)?);
        Ok(Arc::new(App {
            core,
            planned: Arc::default(),
            jobs: Jobs {
                open: uses.ask(JOBS)?,
                put: uses.ask(JOBS + 1)?,
                take: uses.ask(JOBS + 2)?,
                finish: uses.ask(JOBS + 3)?,
            },
            work: uses.maybe_ask(WORK)?,
            works: uses.maybe_ask(WORKS)?,
            settings,
            started: OnceCell::new(),
        }))
    }
}
