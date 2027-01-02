//! The two methods that answer with `text/event-stream` (specification 9.4.2 and
//! 9.4.6). Every event is one JSON-RPC response with a `StreamResponse`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use v2_jsonrpc::Id;
use v2_sdk::{Error, Out, Reply, Val};
use tokio::time::{Instant, sleep};

use crate::ops::{self, Caller};
use crate::serve::answer;
use crate::state::State;
use crate::task::{Run, RunState};
use crate::wire::{Fault, INTERNAL, unsupported};
use crate::params;

/// While nothing happens a comment is sent, so a client that left is noticed.
const BEAT: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_secs(1);

fn head() -> Vec<Val> {
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let headers = [header("content-type", "text/event-stream"), header("cache-control", "no-store")];
    vec![Val::Int(200), Val::list(headers)]
}

/// One event of the stream.
pub(crate) fn event(id: &str, value: Result<Value, Fault>) -> Vec<u8> {
    let body = answer(Id::kept(id), value);
    let mut event = Vec::with_capacity(body.len() + 8);
    event.extend_from_slice(b"data: ");
    event.extend_from_slice(&body);
    event.extend_from_slice(b"\n\n");
    event
}

/// The events that tell a new state of a task.
pub(crate) fn updates(run: &Run) -> Vec<Value> {
    let mut events = Vec::with_capacity(2);
    if let Some(artifact) = run.artifact() {
        events.push(json!({"artifactUpdate": {
            "taskId": run.id, "contextId": run.id, "artifact": artifact, "lastChunk": true,
        }}));
    }
    events.push(json!({"statusUpdate": {"taskId": run.id, "contextId": run.id, "status": run.status()}}));
    events
}

async fn comment(out: &mut Out) -> Result<(), Error> {
    out.send(Val::from(b": wait\n\n".to_vec())).await
}

/// `SendStreamingMessage`. The id of a run is known when the run has ended or
/// waits, so the one event of a task is sent then. A client that leaves earlier
/// drops the work, and with it the route and its run.
pub(crate) fn send(state: Arc<State>, caller: Caller, id: Id<'_>, raw: &str) -> Result<Reply, Fault> {
    let sent = params::send(raw)?;
    state.config.takes(&sent)?;
    let open = state.streams.enter(&caller.tenant, &caller.user, state.config.streams)?;
    let running = state.running.answering(&caller.tenant, &caller.user, state.config.running)?;
    let id = id.raw().to_owned();
    Ok(Reply::with_flow(head(), move |mut out| {
        Box::pin(async move {
            let _places = (open, running);
            let Some(ready) = state.ready.get() else { return Ok(Reply::Nothing) };
            comment(&mut out).await?;
            let work = ops::send(&*state, &ready.catalogue, &caller, sent);
            tokio::pin!(work);
            let done = loop {
                tokio::select! {
                    done = &mut work => break done,
                    () = sleep(BEAT) => comment(&mut out).await?,
                }
            };
            out.send(Val::from(event(&id, done.map(|outcome| outcome.json())))).await?;
            Ok(Reply::Nothing)
        })
    }))
}

/// `SubscribeToTask`: the task, then its changes until it ends or `follow` is
/// over. Leaving this stream does not touch the task.
pub(crate) async fn subscribe(state: Arc<State>, caller: Caller, id: Id<'_>, raw: &str) -> Result<Reply, Fault> {
    let task = params::task_id(raw)?;
    let ready = state.ready.get().ok_or(INTERNAL)?;
    let run = ops::owned(&*state, &ready.catalogue, &caller, &task).await?;
    if run.state.ended() {
        return Err(unsupported("The task has ended. Ask for it with GetTask."));
    }
    let open = state.streams.enter(&caller.tenant, &caller.user, state.config.streams)?;
    let id = id.raw().to_owned();
    Ok(Reply::with_flow(head(), move |mut out| {
        Box::pin(async move {
            let _place = open;
            watch(&state, &caller, &id, run, &mut out).await?;
            Ok(Reply::Nothing)
        })
    }))
}

async fn watch(state: &State, caller: &Caller, id: &str, run: Run, out: &mut Out) -> Result<(), Error> {
    let Some(ready) = state.ready.get() else { return Ok(()) };
    out.send(Val::from(event(id, Ok(json!({"task": run.task(true)}))))).await?;
    let until = Instant::now() + Duration::from_secs(state.config.follow);
    let mut last: RunState = run.state;
    let mut quiet = Duration::ZERO;
    while Instant::now() < until {
        sleep(LOOK).await;
        quiet += LOOK;
        let now = match ops::owned(state, &ready.catalogue, caller, &run.id).await {
            Ok(now) => now,
            Err(fault) => return out.send(Val::from(event(id, Err(fault)))).await,
        };
        if now.state != last {
            last = now.state;
            quiet = Duration::ZERO;
            for one in updates(&now) {
                out.send(Val::from(event(id, Ok(one)))).await?;
            }
            if now.state.ended() {
                break;
            }
        } else if quiet >= BEAT {
            quiet = Duration::ZERO;
            comment(out).await?;
        }
    }
    Ok(())
}
