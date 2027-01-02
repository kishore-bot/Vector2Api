//! `agents.load/1` and `agents.ready/1`, which the engine calls at the start.

use std::collections::HashMap;
use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::book::Book;
use crate::clean;
use crate::core::{Books, Core};
use crate::declare::{self, Agent, Allowed, Declared, Has};
use crate::errors::{not_ready, odd};
use crate::fit::Input;
use crate::memory::book::Notes;
use crate::memory::meaning::Embedder;
use crate::python::Sandbox;
use crate::tool::Target;
use crate::trace;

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

/// The first of `wanted` that is no name in the answer of `rag.sources/1`.
pub(crate) fn unknown_source<'a>(known: &Val, wanted: impl IntoIterator<Item = &'a str>) -> Result<Option<&'a str>, Error> {
    let Val::List(known) = known else { return Err(odd("rag.sources/1")) };
    let has = |name: &str| known.iter().any(|one| matches!(one, Val::Text(text) if text == name));
    Ok(wanted.into_iter().find(|name| !has(name)))
}

async fn sources_known(core: &Core, agents: &[Agent]) -> Result<(), Error> {
    let tools = agents.iter().flat_map(|agent| &agent.tools);
    let wanted: Vec<&str> = tools
        .filter_map(|tool| match &tool.target {
            Target::Source(source) => Some(source.as_str()),
            Target::Route(_) | Target::Remote { .. } | Target::Remember | Target::Python => None,
        })
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let Some(ask) = core.rag_sources else {
        return Err(not_ready("rag: tools need the module rag with `rag.sources/1`. Update it."));
    };
    let known = value(ask, Val::list([]), "rag.sources/1").await?;
    match unknown_source(&known, wanted)? {
        Some(name) => Err(not_ready(format!("the tool rag:{name} names no source of [rag] sources."))),
        None => Ok(()),
    }
}

/// What one call of the model of each agent takes, from `ai.input/1`.
async fn inputs(core: &Core, agents: &mut [Agent]) -> Result<(), Error> {
    let Some(ask) = core.input else { return Ok(()) };
    for agent in agents {
        let answer = value(ask, Val::list([Val::from(agent.profile.as_str())]), "ai.input/1").await?;
        // Nothing for a profile that does not exist; its first call says so.
        if let Val::List(items) = answer
            && let [Val::Int(most), Val::Bool(redacts)] = items.as_slice()
        {
            agent.input = Some(Input { most: usize::try_from(*most).unwrap_or(0), redacts: *redacts });
        }
    }
    Ok(())
}

/// The embedding model of the notes, from `ai.embedding/1`.
async fn embedder(core: &Core) -> Result<(), Error> {
    let (Some(ask), Some(_)) = (core.embedding, core.embed) else {
        return Err(not_ready("Memory(by=\"meaning\") needs ai.embed/1 and ai.embedding/1. Update the module ai."));
    };
    let profile = core.settings.memory_profile.clone();
    // A profile without an embedding model answers nothing.
    let answer = match ask.ask(Val::list([Val::from(profile.as_str())])).await? {
        Reply::Value(value) => value,
        _ => Val::Null,
    };
    let section = if profile.is_empty() { "[ai]".to_owned() } else { format!("[ai.{profile}]") };
    let Val::List(items) = answer else {
        return Err(not_ready(format!(
            "Memory(by=\"meaning\") needs embedding_model in {section}. Set it, or name another profile with \
             [agents] memory_profile, or use Memory() without by=."
        )));
    };
    let [Val::Text(model), Val::Int(most)] = items.as_slice() else { return Err(odd("ai.embedding/1")) };
    let most_input = usize::try_from(*most).unwrap_or(0);
    // A second `ready` keeps the first one.
    let _ = core.embedder.set(Embedder { profile, model: model.clone(), most_input });
    Ok(())
}

async fn value(ask: v2_sdk::Ask, args: Val, service: &str) -> Result<Val, Error> {
    match ask.ask(args).await? {
        Reply::Value(value) => Ok(value),
        _ => Err(odd(service)),
    }
}

/// The `mcp:` tools of the declarations that the settings allow. No server is
/// asked here, so one that is down does not stop the app.
async fn allowed(core: &Core, declared: &[Declared]) -> Result<Vec<Allowed>, Error> {
    let mut found: Vec<Allowed> = Vec::new();
    let Some(ask) = core.mcp_allowed else { return Ok(found) };
    for name in declared.iter().flat_map(|one| &one.tools) {
        let Some((server, tool)) = name.strip_prefix("mcp:").and_then(|named| named.split_once('.')) else {
            continue;
        };
        if found.iter().any(|one| one.name == *name) {
            continue;
        }
        match value(ask, Val::list([Val::from(server), Val::from(tool)]), "mcp_client.allowed/1").await? {
            Val::Null => {}
            Val::List(items) => match items.as_slice() {
                [Val::Bool(writes), Val::Text(permission)] => {
                    let permission = permission.clone();
                    found.push(Allowed { name: name.clone(), writes: *writes, permission });
                }
                _ => return Err(odd("mcp_client.allowed/1")),
            },
            _ => return Err(odd("mcp_client.allowed/1")),
        }
    }
    Ok(found)
}

/// `request_deadline` of the app, from `engine.about/1`.
pub(crate) fn request_deadline_ms(about: &Val) -> Result<i64, Error> {
    match about {
        Val::List(items) => match items.get(2) {
            Some(Val::Int(deadline)) => Ok(*deadline),
            _ => Err(odd("engine.about/1")),
        },
        _ => Err(odd("engine.about/1")),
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
    let about = value(core.about, Val::list([]), "engine.about/1").await?;
    let deadline_ms = request_deadline_ms(&about)?;
    let (record, texts) = recorded(&about);
    let remote = allowed(core, &declared).await?;
    let database = core.durable();
    let code = match core.sandbox_permission {
        None => Sandbox::Missing,
        Some(ask) => match value(ask, Val::list([]), "sandbox.permission/1").await? {
            Val::Text(permission) => Sandbox::Permission(permission),
            _ => Sandbox::NoPermission,
        },
    };
    let has = Has { routes: &routes, rag: core.rag.is_some(), database, deadline_ms, remote: &remote, sandbox: &code };
    let mut agents = declare::agents(declared, &has).map_err(not_ready)?;
    inputs(core, &mut agents).await?;
    sources_known(core, &agents).await?;
    if agents.iter().any(|agent| agent.by_meaning) {
        embedder(core).await?;
    }
    // As above, for the table of the notes: also without an agent with memory, since
    // the clean-up, `userdata` and the note services use it.
    if let Books::Db(book) = &core.books {
        book.notes("agents:start", "x", 1).await.map_err(|error| {
            not_ready(format!("the notes cannot be read; run `vector2 migrate` to make them ({})", error.code()))
        })?;
    }
    let agents: HashMap<_, _> = agents.into_iter().map(|agent| (agent.name.clone(), Arc::new(agent))).collect();
    if record && !core.settings.folder.is_empty() {
        // A second `ready` keeps the first one.
        let _ = core.journal.set(v2_agent_journal::Journal::new(&core.settings.folder, texts));
    }
    // A second `ready` keeps the first list.
    let _ = core.agents.set(agents);
    Ok(())
}

/// `[pulse]` of the app, at the end of `engine.about/1`: recorded, with texts.
pub(crate) fn recorded(about: &Val) -> (bool, bool) {
    let Val::List(items) = about else { return (false, false) };
    let on = |at: usize| matches!(items.get(at), Some(Val::Bool(true)));
    (on(5), on(6))
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        checked(&core).await?;
        if core.journal.get().is_some() {
            call.background(trace::serve(core.clone()))?;
        }
        // Only stored runs grow old; a run in memory goes when it ends.
        if core.durable() && core.cleaning.set(()).is_ok() {
            call.background(clean::serve(core.clone()))?;
        }
        Ok(Reply::Nothing)
    })
}
