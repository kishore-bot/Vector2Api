//! Fixture `relay`: reads the flows of the fixture `flow`. Its module.toml names
//! them in `uses`, in the order of [`Relay::open`].

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use v2_sdk::{Ask, Call, Error, Flow, Host, Module, NoSettings, Reader, Remote, Reply, Service, Val, Work};

pub struct Relay;

pub struct State {
    count: Reader,
    fail: Reader,
    forever: Reader,
    slow: Reader,
    dropped: Ask,
    /// Place 5 of `uses` is optional, and no module gives it.
    missing: bool,
    /// A flow that a call opened and kept for a later one.
    kept: Mutex<Option<Flow>>,
    raw_next: Option<Remote>,
    found_flow: bool,
}

impl Module for Relay {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "relay";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::later("relay.sum/1", sum),
        Service::later("relay.fail/1", fail),
        Service::later("relay.cancel/1", cancel),
        Service::later("relay.shape/1", shape),
        Service::later("relay.keep/1", keep),
        Service::later("relay.read/1", read),
        Service::later("relay.give/1", give),
        Service::later("relay.limit/1", limit),
        Service::later("relay.other/1", other),
        Service::later("relay.find/1", find),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        let uses = host.uses();
        Ok(State {
            count: uses.reader(0)?,
            fail: uses.reader(1)?,
            forever: uses.reader(2)?,
            slow: uses.reader(3)?,
            dropped: uses.ask(4)?,
            missing: uses.maybe_ask(5)?.is_none(),
            kept: Mutex::new(None),
            raw_next: host.find("engine.flow_next/1", ""),
            found_flow: host.find("flow.count/1", "").is_some(),
        })
    }
}

fn one(number: i64) -> Val {
    Val::list([Val::Int(number)])
}

/// Reads to the end: the sum of the numbers and the count of blocks.
async fn drain(flow: &mut Flow) -> Result<(i64, i64), Error> {
    let (mut sum, mut blocks) = (0, 0);
    while let Some(block) = flow.next().await? {
        for at in 0..block.len() {
            sum += block.items().int(at)?;
        }
        blocks += 1;
    }
    Ok((sum, blocks))
}

/// `[count]` -> `[sum, blocks]`.
fn sum(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let mut flow = call.instance().count.open(one(count)).await?;
        let (sum, blocks) = drain(&mut flow).await?;
        Ok(Reply::Value(Val::list([Val::Int(sum), Val::Int(blocks)])))
    })
}

/// `[count]` -> `[items, code of the error, whether the next read fails too]`.
fn fail(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let mut flow = call.instance().fail.open(one(count)).await?;
        let mut items = 0;
        let code = loop {
            match flow.next().await {
                Ok(Some(block)) => items += block.len() as i64,
                Ok(None) => return Err(Error::failed("test", "a failed flow ended as if all was well")),
                Err(error) => break error.code().to_owned(),
            }
        };
        let again = flow.next().await.is_err();
        Ok(Reply::Value(Val::list([Val::Int(items), Val::from(code), Val::Bool(again)])))
    })
}

/// Cancels reads of a slow flow, then reads: nothing is lost. -> `[cancelled, sum]`.
fn cancel(call: Call<State>) -> Work {
    Box::pin(async move {
        let mut flow = call.instance().slow.open(one(100)).await?;
        let mut cancelled = 0i64;
        for _ in 0..3 {
            if tokio::time::timeout(Duration::from_millis(5), flow.next()).await.is_err() {
                cancelled += 1;
            }
        }
        let (sum, _) = drain(&mut flow).await?;
        Ok(Reply::Value(Val::list([Val::Int(cancelled), Val::Int(sum)])))
    })
}

/// `map`, `filter` and `take` over a flow without end -> the items, and how many
/// works the other module has stopped since it opened.
fn shape(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let flow = state.forever.open(Val::list([])).await?;
        let mut shaped = flow
            .map(|item| match item {
                Val::Int(number) => number,
                _ => -1,
            })
            .filter(|number| number % 2 == 0)
            .map(|number| number * 10)
            .take(5);
        let mut items = Vec::new();
        while let Some(more) = shaped.next().await? {
            items.extend(more.into_iter().map(Val::Int));
        }
        // The close of the flow reaches the thread of the other module a moment later.
        let mut tries = 0;
        let stopped = loop {
            let Reply::Value(stopped) = state.dropped.ask(Val::list([])).await? else {
                return Err(Error::failed("test", "no count"));
            };
            tries += 1;
            if !matches!(stopped, Val::Int(0)) || tries == 1000 {
                break stopped;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        Ok(Reply::Value(Val::list([Val::List(items), stopped, Val::Bool(state.missing)])))
    })
}

/// `[count]`: opens a flow and keeps it after the call has ended.
fn keep(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let flow = call.instance().count.open(one(count)).await?;
        *call.instance().kept.lock().unwrap_or_else(PoisonError::into_inner) = Some(flow);
        Ok(Reply::Nothing)
    })
}

/// Reads the flow that `relay.keep/1` kept -> the sum.
fn read(call: Call<State>) -> Work {
    Box::pin(async move {
        let kept = call.instance().kept.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mut flow = kept.ok_or_else(|| Error::refused("E_NOT_FOUND", "no flow was kept"))?;
        let (sum, _) = drain(&mut flow).await?;
        Ok(Reply::Value(Val::Int(sum)))
    })
}

/// `[count]`: the list `[200, flow]`, where the flow is the one of the other
/// module, handed on.
fn give(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let flow = call.instance().count.open(one(count)).await?;
        Ok(Reply::giving(vec![Val::Int(200)], flow))
    })
}

/// `[count]`: opens up to `count` flows without closing one -> `[opened, code]`.
fn limit(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let mut open = Vec::new();
        let mut code = String::new();
        for _ in 0..count {
            match call.instance().forever.open(Val::list([])).await {
                Ok(flow) => open.push(flow),
                Err(error) => {
                    code = error.code().to_owned();
                    break;
                }
            }
        }
        Ok(Reply::Value(Val::list([Val::Int(open.len() as i64), Val::from(code)])))
    })
}

/// `[number]`: asks the engine for a flow that this module does not own.
fn other(call: Call<State>) -> Work {
    Box::pin(async move {
        let number = call.args()?.int(0)?;
        let Some(next) = call.instance().raw_next else {
            return Err(Error::failed("test", "the engine gives no flows"));
        };
        call.host().ask(next, Val::list([Val::Int(number), Val::Int(1)])).await
    })
}

/// Whether a plain `find` gave the number of a flow service, which it must not.
fn find(call: Call<State>) -> Work {
    Box::pin(async move { Ok(Reply::Value(Val::Bool(call.instance().found_flow))) })
}

v2_sdk::export_module!(Relay);
