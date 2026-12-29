//! Fixture `door`: the doors of the engine. `door.routes/1` and `door.call/1` pass
//! their arguments on to the engine's own services, so a test sees what the engine
//! answers. `door.act/1` calls a route for the caller of the request that asks it.
//! `door.web/1` answers a web path that its `module.toml` gives as `[[routes]]`
//! tables, with a status, headers and a body that show what it was given.

use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Remote, Reply, Service, Val, Work};

pub struct Door;

/// What `open` keeps: the engine services, found once. None when the engine does not give them.
pub struct State {
    routes: Option<Remote>,
    call: Option<Remote>,
}

impl Module for Door {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "door";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::later("door.routes/1", routes),
        Service::later("door.call/1", call),
        Service::later("door.act/1", act),
        Service::now("door.web/1", web),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        Ok(State {
            routes: host.find("engine.routes/1", ""),
            call: host.find("engine.call/1", ""),
        })
    }
}

fn routes(call: Call<State>) -> Work {
    Box::pin(async move {
        let _ = call.args()?;
        let Some(remote) = call.instance().routes else {
            return Err(Error::failed("no_routes", "the engine does not give engine.routes/1"));
        };
        call.host().ask(remote, Val::list([])).await
    })
}

fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let value = call.args()?.to_val();
        let Some(remote) = call.instance().call else {
            return Err(Error::failed("no_call", "the engine does not give engine.call/1"));
        };
        call.host().ask(remote, value).await
    })
}

/// `[asker, number, input]`: the handle of the asker cell goes to `engine.call/1`,
/// so the route runs for the same caller, one module call deeper.
fn act(call: Call<State>) -> Work {
    Box::pin(async move {
        let Val::List(mut args) = call.args()?.to_val() else {
            return Err(Error::refused("E_VALIDATION", "door.act takes [asker, number, input]"));
        };
        if args.len() != 3 {
            return Err(Error::refused("E_VALIDATION", "door.act takes three values"));
        }
        // The asker is NULL or `[handle, tenant, user, permissions]`.
        if let Val::List(asker) = &args[0] {
            args[0] = asker.first().cloned().unwrap_or(Val::Null);
        }
        args.swap(0, 1);
        let Some(remote) = call.instance().call else {
            return Err(Error::failed("no_call", "the engine does not give engine.call/1"));
        };
        call.host().ask(remote, Val::List(args)).await
    })
}

/// `[method, path, query, headers, asker, body]`. The header `x-door-asker` says
/// whether the engine verified a caller.
fn web(_state: &State, args: Args<'_>) -> Result<Reply, Error> {
    let known = match args.to_val() {
        Val::List(items) => matches!(items.get(4), Some(Val::List(_))),
        _ => false,
    };
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    Ok(Reply::Value(Val::list([
        Val::from(201i64),
        Val::list([header("x-door", "1"), header("x-door-asker", if known { "yes" } else { "no" })]),
        Val::from(b"door".to_vec()),
    ])))
}

v2_sdk::export_module!(Door);
