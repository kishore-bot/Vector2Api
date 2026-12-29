//! Fixture `flow`: gives flows. One ends, one fails in the middle, one panics, one
//! never ends, one says nothing, one is slow and one has large items. `flow.web/1`
//! answers a flow inside its answer, and `flow.dropped/1` says how many works
//! were stopped, so a test sees that a reader who leaves stops the work.
//! `flow.quiets/1` says how many works of `flow.quiet/1` were made: a reader who
//! leaves before that leaves no work to stop.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::time::Duration;

use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Out, Reply, Service, Val, Work};

pub struct Flows;

#[derive(Default)]
pub struct State {
    dropped: Arc<AtomicI64>,
    quiets: AtomicI64,
}

impl Module for Flows {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "flow";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::flow("flow.count/1", count),
        Service::flow("flow.fail/1", fail),
        Service::flow("flow.panic/1", boom),
        Service::flow("flow.forever/1", forever).buffer(4),
        Service::flow("flow.quiet/1", quiet),
        Service::flow("flow.slow/1", slow),
        Service::flow("flow.large/1", large),
        Service::later("flow.web/1", web),
        Service::now("flow.dropped/1", dropped),
        Service::now("flow.quiets/1", quiets),
    ];

    fn open(_settings: NoSettings, _host: &Host) -> Result<State, Error> {
        Ok(State::default())
    }
}

/// Counts a work that is dropped, however that happens.
struct Stopped(Arc<AtomicI64>);

impl Drop for Stopped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

async fn numbers(out: &mut Out, count: i64) -> Result<(), Error> {
    for number in 0..count {
        out.send(number).await?;
    }
    Ok(())
}

/// `[count]`: the numbers below `count`, then the end.
fn count(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        numbers(&mut out, count).await?;
        Ok(Reply::Nothing)
    })
}

/// `[count]`: the numbers below `count`, then an error.
fn fail(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        numbers(&mut out, count).await?;
        Err(Error::refused("E_CONFLICT", "the source broke"))
    })
}

/// One item, then a panic.
fn boom(_call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        out.send(1i64).await?;
        panic!("flow boom");
    })
}

/// Numbers without end.
fn forever(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let _stopped = Stopped(Arc::clone(&call.instance().dropped));
        let mut number = 0i64;
        loop {
            out.send(number).await?;
            number += 1;
        }
    })
}

/// Never an item and never an end.
fn quiet(call: Call<State>, _out: Out) -> Work {
    // Made here, not in the work: a reader may leave before the work ever ran.
    let stopped = Stopped(Arc::clone(&call.instance().dropped));
    call.instance().quiets.fetch_add(1, Relaxed);
    Box::pin(async move {
        let _stopped = stopped;
        pending().await
    })
}

/// `[milliseconds]`: one item after that time, then the end.
fn slow(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let wait = u64::try_from(call.args()?.int(0)?).unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(wait)).await;
        out.send(1i64).await?;
        Ok(Reply::Nothing)
    })
}

/// `[count, size]`: `count` items of `size` bytes each.
fn large(call: Call<State>, mut out: Out) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let (count, size) = (args.int(0)?, usize::try_from(args.int(1)?).unwrap_or(0));
        for _ in 0..count {
            out.send(vec![7u8; size]).await?;
        }
        Ok(Reply::Nothing)
    })
}

/// `[count]`: the list `[200, flow]`, the shape of a web answer.
fn web(call: Call<State>) -> Work {
    Box::pin(async move {
        let count = call.args()?.int(0)?;
        let stopped = Stopped(Arc::clone(&call.instance().dropped));
        Ok(Reply::with_flow(vec![Val::Int(200)], move |mut out| {
            Box::pin(async move {
                let _stopped = stopped;
                numbers(&mut out, count).await?;
                Ok(Reply::Nothing)
            })
        }))
    })
}

fn dropped(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::Int(state.dropped.load(Relaxed))))
}

fn quiets(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::Int(state.quiets.load(Relaxed))))
}

v2_sdk::export_module!(Flows);
