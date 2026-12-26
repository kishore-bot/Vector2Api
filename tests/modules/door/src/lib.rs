//! Fixture `door`: the doors of the engine. `door.routes/1` and `door.call/1` pass
//! their arguments on to the engine's own services, so a test sees what the engine
//! answers. `door.web/1` answers a web path that its `module.toml` gives as a
//! `[[routes]]` table, with a status, a header and a body.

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

fn web(_state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::list([
        Val::from(201i64),
        Val::list([Val::list([Val::from("x-door"), Val::from("1")])]),
        Val::from(b"door".to_vec()),
    ])))
}

v2_sdk::export_module!(Door);
