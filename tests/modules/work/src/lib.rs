//! Fixture `work`: door 3 as a module meets it. `work.works/1` and `work.work/1`
//! pass their arguments on to the engine, so a test sees what the engine answers.
//! `work.cancel/1` stops waiting after a while, which cancels the run.
//! `work.ready/1` runs the methods whose option `at_ready` is true and calls route
//! 0, before the port is open. `work.command/1` is `vector2 work run NAME | wait |
//! list`.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use v2_sdk::{Args, AsyncHost, Call, Error, Host, Module, NoSettings, Remote, Reply, Service, Val, Work};

pub struct Runner;

/// The engine services, found once. None when the engine does not give them.
pub struct State {
    works: Option<Remote>,
    work: Option<Remote>,
    routes: Option<Remote>,
    call: Option<Remote>,
    /// What `ready` got, for `work.seen/1`.
    seen: Mutex<Vec<Val>>,
}

impl Module for Runner {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "work";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::later("work.works/1", works),
        Service::later("work.work/1", work),
        Service::later("work.cancel/1", cancel),
        Service::later("work.ready/1", ready),
        Service::now("work.seen/1", seen),
        Service::later("work.command/1", command),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        Ok(State {
            works: host.find("engine.works/1", ""),
            work: host.find("engine.work/1", ""),
            routes: host.find("engine.routes/1", ""),
            call: host.find("engine.call/1", ""),
            seen: Mutex::default(),
        })
    }
}

fn found(remote: Option<Remote>) -> Result<Remote, Error> {
    remote.ok_or_else(|| Error::failed("old_engine", "the engine does not give door 3"))
}

async fn value(host: &AsyncHost, remote: Remote, args: Val) -> Result<Val, Error> {
    match host.ask(remote, args).await? {
        Reply::Value(value) => Ok(value),
        _ => Err(Error::failed("odd", "the engine answered no value")),
    }
}

/// The answer of an ask as a value: an error becomes `[code, message]`.
fn shown(result: Result<Val, Error>) -> Val {
    result.unwrap_or_else(|error| {
        Val::list([Val::from(error.code()), Val::from(error.message())])
    })
}

fn works(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?.to_val();
        let works = found(call.instance().works)?;
        call.host().ask(works, args).await
    })
}

fn work(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?.to_val();
        let work = found(call.instance().work)?;
        call.host().ask(work, args).await
    })
}

/// `[number, tenant, user, permissions, input, seconds, id, limited, millis]`: asks for a run
/// and gives up after `millis`. True: it gave up, so the run was cancelled.
fn cancel(call: Call<State>) -> Work {
    Box::pin(async move {
        let Val::List(mut args) = call.args()?.to_val() else {
            return Err(Error::refused("E_VALIDATION", "work.cancel takes nine values"));
        };
        let Some(Val::Int(millis)) = args.pop() else {
            return Err(Error::refused("E_VALIDATION", "the last value is milliseconds"));
        };
        let work = found(call.instance().work)?;
        let asked = call.host().ask(work, Val::List(args));
        let wait = Duration::from_millis(millis.unsigned_abs());
        let gave_up = tokio::time::timeout(wait, asked).await.is_err();
        Ok(Reply::Value(Val::from(gave_up)))
    })
}

/// The number and name of each work, and whether `at_ready` is set.
fn listed(list: Val) -> Vec<(i64, String, bool)> {
    let Val::List(items) = list else {
        return Vec::new();
    };
    let one = |item: Val| {
        let Val::List(parts) = item else { return None };
        // More values may follow in a later engine.
        let [Val::Int(number), Val::Text(name), Val::List(options), ..] = &parts[..] else {
            return None;
        };
        let at_ready = options.iter().any(|option| {
            matches!(option, Val::List(pair)
                if matches!(&pair[..], [Val::Text(key), Val::Bool(true)] if key == "at_ready"))
        });
        Some((*number, name.clone(), at_ready))
    };
    items.into_iter().filter_map(one).collect()
}

/// The arguments of `engine.work/1` for a run without a tenant.
fn plain(number: i64, id: &str) -> Val {
    Val::list([
        Val::from(number),
        Val::Null,
        Val::Null,
        Val::list([]),
        Val::from(b"{}".to_vec()),
        Val::from(30i64),
        Val::from(id),
        Val::Bool(false),
    ])
}

fn ready(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let works = found(state.works)?;
        let work = found(state.work)?;
        let list = value(call.host(), works, Val::list([Val::from("work")])).await?;
        let mut seen = Vec::new();
        for (number, _, at_ready) in listed(list) {
            if at_ready {
                seen.push(shown(value(call.host(), work, plain(number, "ready")).await));
            }
        }
        if !seen.is_empty() {
            // Also a route of the app answers before the port is open.
            let (Some(routes), Some(door)) = (state.routes, state.call) else {
                return Err(Error::failed("old_engine", "no engine.call/1"));
            };
            let _ = value(call.host(), routes, Val::list([])).await?;
            let args = Val::list([Val::from(0i64), Val::Null, Val::from(b"{}".to_vec())]);
            seen.push(shown(value(call.host(), door, args).await));
        }
        state.seen.lock().unwrap_or_else(PoisonError::into_inner).extend(seen);
        Ok(Reply::Nothing)
    })
}

fn seen(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    let seen = state.seen.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(Reply::Value(Val::list(seen.iter().cloned())))
}

/// `[entry, folder, words, flavor]` -> `[exit, text]`. Words: run NAME, seen, wait, list.
fn command(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let words = args.list(2)?;
        let mut said = Vec::new();
        for at in 0..words.len() {
            said.push(words.text(at)?.to_owned());
        }
        let words: Vec<&str> = said.iter().map(String::as_str).collect();
        if words.as_slice() == ["wait"] {
            // Until the app gives up on the command, at a signal.
            std::future::pending::<()>().await;
        }
        let state = call.instance();
        let list = value(call.host(), found(state.works)?, Val::list([Val::from("work")])).await?;
        let list = listed(list);
        let (exit, text) = match words.as_slice() {
            // What `ready` got: a status and body, or a code and message.
            ["seen"] => {
                let seen = state.seen.lock().unwrap_or_else(PoisonError::into_inner);
                let lines = seen.iter().map(|one| match one {
                    Val::List(parts) => match &parts[..] {
                        [Val::Int(status), Val::Bytes(body)] => {
                            format!("{status} {}\n", String::from_utf8_lossy(body))
                        }
                        other => format!("refused {other:?}\n"),
                    },
                    other => format!("odd {other:?}\n"),
                });
                (0, lines.collect())
            }
            ["run", name] => match list.iter().find(|(_, known, _)| known == name) {
                Some((number, _, _)) => {
                    let answer = value(call.host(), found(state.work)?, plain(*number, "command"));
                    match answer.await? {
                        Val::List(parts) => match <[Val; 2]>::try_from(parts) {
                            Ok([Val::Int(status), Val::Bytes(body)]) => {
                                (0i64, format!("{status} {}\n", String::from_utf8_lossy(&body)))
                            }
                            _ => (1, "odd answer\n".to_owned()),
                        },
                        _ => (1, "odd answer\n".to_owned()),
                    }
                }
                None => (1, format!("no work is named {name}\n")),
            },
            _ => (0, list.iter().map(|(_, name, _)| format!("{name}\n")).collect()),
        };
        Ok(Reply::Value(Val::list([Val::from(exit), Val::from(text)])))
    })
}

v2_sdk::export_module!(Runner);
