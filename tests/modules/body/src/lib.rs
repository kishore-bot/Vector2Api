//! Fixture `body`: web answers whose body is a flow. The query says which one:
//! `end`, `early` (fails before the first piece), `middle` (fails after one),
//! `forever`, `handed` (a flow of `flow.large/1`, given on) and `down` (a 503
//! with a flow, on purpose). `body.closed/1` counts the stopped works.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::time::Duration;

use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Out, Reader, Reply, Service, Val, Work};

pub struct Body;

pub struct State {
    large: Reader,
    closed: Arc<AtomicI64>,
}

impl Module for Body {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "body";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] =
        &[Service::later("body.web/1", web), Service::now("body.closed/1", closed)];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        Ok(State { large: host.uses().reader(0)?, closed: Arc::default() })
    }
}

/// Counts a work that is dropped, however that happens.
struct Closed(Arc<AtomicI64>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

fn head(status: i64) -> Vec<Val> {
    let kind = Val::list([Val::from("content-type"), Val::from("text/plain")]);
    vec![Val::Int(status), Val::list([kind])]
}

/// Sends `pieces`, then ends, or fails when `broken`.
async fn pieces(mut out: Out, pieces: &[&str], broken: bool) -> Result<Reply, Error> {
    for piece in pieces {
        out.send(piece.as_bytes().to_vec()).await?;
    }
    match broken {
        true => Err(Error::refused("E_NOT_FOUND", "the source broke")),
        false => Ok(Reply::Nothing),
    }
}

fn web(call: Call<State>) -> Work {
    Box::pin(async move {
        // [method, path, query, headers, asker, body]
        let case = call.args()?.text(2)?.to_owned();
        let closed = Closed(Arc::clone(&call.instance().closed));
        let reply = match case.as_str() {
            "end" => Reply::with_flow(head(200), |out| Box::pin(pieces(out, &["one,", "two"], false))),
            "early" => Reply::with_flow(head(200), |out| Box::pin(pieces(out, &[], true))),
            "middle" => Reply::with_flow(head(200), |out| Box::pin(pieces(out, &["one,"], true))),
            "down" => Reply::with_flow(head(503), |out| Box::pin(pieces(out, &["later"], false))),
            "forever" => Reply::with_flow(head(200), move |mut out| {
                Box::pin(async move {
                    let _closed = closed;
                    loop {
                        out.send(b"tick,".to_vec()).await?;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
            }),
            "handed" => {
                let args = Val::list([Val::Int(3), Val::Int(4)]);
                Reply::giving(head(200), call.instance().large.open(args).await?)
            }
            _ => return Err(Error::refused("E_NOT_FOUND", "no such case")),
        };
        Ok(reply)
    })
}

fn closed(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::Int(state.closed.load(Relaxed))))
}

v2_sdk::export_module!(Body);
