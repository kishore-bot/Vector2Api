//! `agents.load/1` and `agents.ready/1`, which the engine calls at the start.

use std::collections::HashMap;
use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::book::Book;
use crate::core::{Books, Core};
use crate::declare::{self, Has};
use crate::errors::{not_ready, odd};
use crate::tool::Target;

/// `prepare`: the tables reach the database module. `vector2 migrate` needs them.
pub(crate) fn load(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        if let Books::Db(book) = &core.books {
            book.store.load().await?;
        }
        Ok(Reply::Nothing)
    })
}

/// `rag` checks the source before it makes a vector, and the date after that. So a
/// wrong date finds a wrong source without any call of a model.
async fn source_known(core: &Core, source: &str) -> Result<(), Error> {
    let Some(rag) = core.rag else { return Ok(()) };
    let probe = Val::list([Val::Int(0), Val::from("agents:start"), Val::from("agents"), Val::list([])]);
    let args = Val::list([
        probe,
        Val::from("check"),
        Val::Null,
        Val::Float(0.2),
        Val::Int(1),
        Val::list([Val::from(source)]),
        Val::from("no date"),
        Val::Null,
    ]);
    match rag.ask(args).await {
        Err(error) if error.message().contains("source ID") => {
            Err(not_ready(format!("the tool rag:{source} names no source of [rag] sources.")))
        }
        // The wrong date was refused, so the source passed.
        Err(error) if error.code() == "E_VALIDATION" => Ok(()),
        _ => Err(not_ready(format!("the tool rag:{source} could not be checked. Look at the module rag."))),
    }
}

async fn value(ask: v2_sdk::Ask, args: Val, service: &str) -> Result<Val, Error> {
    match ask.ask(args).await? {
        Reply::Value(value) => Ok(value),
        _ => Err(odd(service)),
    }
}

async fn checked(core: &Core) -> Result<(), Error> {
    if let Books::Db(book) = &core.books {
        book.store.load().await?;
        // One cheap read, so that missing tables stop the start with what to run.
        core.books.get("agents:start", "00000000-0000-4000-8000-000000000000").await.map_err(|error| {
            not_ready(format!("the tables cannot be read; run `vector2 migrate` to make them ({})", error.code()))
        })?;
    }
    let works = value(core.works, Val::list([Val::from("agents")]), "engine.works/1").await?;
    let declared = declare::declared(&works).ok_or_else(|| odd("engine.works/1"))?;
    let routes = value(core.routes, Val::list([]), "engine.routes/1").await?;
    let routes = declare::routes(&routes).ok_or_else(|| odd("engine.routes/1"))?;
    let has = Has { routes: &routes, rag: core.rag.is_some(), database: core.durable() };
    let agents = declare::agents(declared, &has).map_err(not_ready)?;
    for tool in agents.iter().flat_map(|agent| &agent.tools) {
        if let Target::Source(source) = &tool.target {
            source_known(core, source).await?;
        }
    }
    let agents: HashMap<_, _> = agents.into_iter().map(|agent| (agent.name.clone(), Arc::new(agent))).collect();
    // A second `ready` keeps the first list.
    let _ = core.agents.set(agents);
    Ok(())
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        checked(&core).await?;
        Ok(Reply::Nothing)
    })
}
