//! What the instance keeps, the start, and the calls to the app.

use std::sync::{Arc, OnceLock};

use v2_sdk::{Ask, Call, Error, Host, Level, Reply, Val, Work};

use crate::card;
use crate::catalogue::Catalogue;
use crate::limits::{Calls, Counter};
use crate::ops::{Agents, Doors};
use crate::remote::Remote;
use crate::settings::Config;
use crate::wire::{Fault, INTERNAL, NO_TASK, NOT_CANCELABLE, unsupported};

/// The places in `uses` of module.toml.
const ROUTES: usize = 0;
const CALL: usize = 1;
const GET: usize = 2;
const STOP: usize = 3;
const UNFINISHED: usize = 4;
const RESUME: usize = 5;

/// Made before the port is open.
pub(crate) struct Ready {
    pub(crate) catalogue: Catalogue,
    /// The finished agent card.
    pub(crate) card: Vec<u8>,
}

pub struct State {
    pub(crate) config: Config,
    pub(crate) host: Host,
    routes: Ask,
    call: Ask,
    get: Option<Ask>,
    stop: Option<Ask>,
    unfinished: Option<Ask>,
    resume: Option<Ask>,
    pub(crate) ready: OnceLock<Ready>,
    pub(crate) running: Calls,
    pub(crate) streams: Counter,
    pub(crate) remotes: Vec<Arc<Remote>>,
}

impl State {
    pub(crate) fn new(mut config: Config, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let remotes = std::mem::take(&mut config.remotes).into_iter().map(|server| {
            let name = server.name.clone();
            let made = Remote::new(server).map(Arc::new);
            made.map_err(|why| Error::failed("client", format!("[a2a.{name}] {why}")))
        });
        let remotes = remotes.collect::<Result<_, _>>()?;
        Ok(Self {
            remotes,
            config,
            host: *host,
            routes: uses.ask(ROUTES)?,
            call: uses.ask(CALL)?,
            get: uses.maybe_ask(GET)?,
            stop: uses.maybe_ask(STOP)?,
            unfinished: uses.maybe_ask(UNFINISHED)?,
            resume: uses.maybe_ask(RESUME)?,
            ready: OnceLock::new(),
            running: Calls::default(),
            streams: Counter::default(),
        })
    }

    /// A failed ask. The log gets its code, never an argument.
    fn broken(&self, what: &str, code: &str) -> Fault {
        self.host.log(Level::Error, &format!("a2a: {what} failed: {code}"));
        INTERNAL
    }

    async fn prepare(&self) -> Result<(), Error> {
        if !self.config.serves() {
            return Ok(());
        }
        let refuse = |why: String| Error::refused("bad_settings", why);
        let agents = [&self.get, &self.stop, &self.unfinished, &self.resume];
        if !self.config.agents.is_empty() && agents.iter().any(|one| one.is_none()) {
            return Err(refuse("[a2a] names agents: add \"agents\" to [modules] use in vector.toml".into()));
        }
        let Reply::Value(routes) = self.routes.ask(Val::list([])).await? else {
            return Err(Error::failed("bad_answer", "engine.routes/1 gave no value. Update vector2api."));
        };
        let catalogue = Catalogue::new(&self.config, &routes).map_err(refuse)?;
        let card = card::build(&self.config, &catalogue);
        // A second `ready` keeps the first.
        let _ = self.ready.set(Ready { catalogue, card });
        Ok(())
    }
}

/// `a2a.ready/1`.
pub(crate) fn ready(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    Box::pin(async move {
        state.prepare().await?;
        Ok(Reply::Nothing)
    })
}

impl Doors for State {
    async fn call(&self, route: i64, handle: i64, input: Vec<u8>) -> Result<(i64, Vec<u8>), Fault> {
        let args = Val::list([Val::Int(route), Val::Int(handle), Val::from(input)]);
        match self.call.ask(args).await {
            Ok(Reply::Value(Val::List(items))) => match <[Val; 2]>::try_from(items) {
                Ok([Val::Int(status), Val::Bytes(body)]) => Ok((status, body)),
                _ => Err(self.broken("engine.call/1", "form")),
            },
            Ok(_) => Err(self.broken("engine.call/1", "form")),
            Err(error) if error.code() == "E_FORBIDDEN" => Err(crate::wire::FORBIDDEN),
            Err(error) => Err(self.broken("engine.call/1", error.code())),
        }
    }

    async fn agents(&self, service: Agents, asker: Val, run: Option<&str>) -> Result<Val, Fault> {
        let ask = match service {
            Agents::Get => &self.get,
            Agents::Stop => &self.stop,
            Agents::Unfinished => &self.unfinished,
            Agents::Resume => &self.resume,
        };
        let Some(ask) = ask else { return Err(NO_TASK) };
        let args = std::iter::once(asker).chain(run.map(Val::from));
        match ask.ask(Val::list(args)).await {
            Ok(Reply::Value(value)) => Ok(value),
            Ok(_) => Err(self.broken("agents", "form")),
            Err(error) => Err(match error.code() {
                "E_NOT_FOUND" => NO_TASK,
                "E_VALIDATION" if service == Agents::Get => NO_TASK,
                "E_CONFLICT" if service == Agents::Stop => NOT_CANCELABLE,
                "E_CONFLICT" => unsupported("The task cannot go on now. Try again."),
                "E_FORBIDDEN" => crate::wire::FORBIDDEN,
                code => self.broken("agents", code),
            }),
        }
    }
}
