//! Fixture `good`: follows every rule. A sync echo, an async echo with a delay, and
//! an async service that asks `good.echo/1` of its own module through the host.

use std::time::Duration;

use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Reply, Remote, Service, Work};

pub struct Good;

/// What `open` keeps: the number of the echo service, found once.
pub struct State {
    echo: Option<Remote>,
}

impl Module for Good {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "good";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::now("good.echo/1", echo),
        Service::later("good.later/1", later),
        Service::later("good.ask/1", ask),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        Ok(State { echo: host.find("good.echo/1", "") })
    }
}

fn echo(_state: &State, args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(args.to_val()))
}

fn later(call: Call<State>) -> Work {
    Box::pin(async move {
        let value = call.args()?.to_val();
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok(Reply::Value(value))
    })
}

fn ask(call: Call<State>) -> Work {
    Box::pin(async move {
        let value = call.args()?.to_val();
        let Some(remote) = call.instance().echo else {
            return Err(Error::failed("no_echo", "the echo service was not found"));
        };
        call.host().ask(remote, value).await
    })
}

v2_sdk::export_module!(Good);
