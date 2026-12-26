//! Fixture `who`: the door of callers. `identity.verify/1` (see `token.rs`),
//! `who.web/1` answers its web paths with what it was given, and `who.prepare/1`
//! and `who.ready/1` count the starts, which `who.seen/1` tells.

mod token;

use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Reply, Service, Val, Work};

pub struct Who;

#[derive(Default)]
pub struct State {
    prepared: AtomicI64,
    ready: AtomicI64,
}

impl Module for Who {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "who";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::now("identity.verify/1", verify),
        Service::now("who.web/1", web),
        Service::later("who.prepare/1", prepare),
        Service::later("who.ready/1", ready),
        Service::now("who.seen/1", seen),
    ];

    fn open(_settings: NoSettings, _host: &Host) -> Result<State, Error> {
        Ok(State::default())
    }
}

fn verify(_state: &State, args: Args<'_>) -> Result<Reply, Error> {
    token::verify("who", args)
}

fn prepare(call: Call<State>) -> Work {
    Box::pin(async move {
        call.instance().prepared.fetch_add(1, Relaxed);
        Ok(Reply::Value(Val::Null))
    })
}

/// Fails when `VECTOR2_TEST_WHO_FAIL` is set, and leaves a task behind otherwise.
fn ready(call: Call<State>) -> Work {
    Box::pin(async move {
        if std::env::var_os("VECTOR2_TEST_WHO_FAIL").is_some() {
            return Err(Error::refused("E_UNAVAILABLE", "who was told to fail"));
        }
        call.instance().ready.fetch_add(1, Relaxed);
        call.background(std::future::pending())?;
        Ok(Reply::Value(Val::Null))
    })
}

fn seen(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::list([
        Val::from(state.prepared.load(Relaxed)),
        Val::from(state.ready.load(Relaxed)),
    ])))
}

fn words(value: &Val) -> String {
    match value {
        Val::Text(text) => text.clone(),
        Val::Bool(value) => value.to_string(),
        Val::Int(_) => "#".into(),
        Val::List(items) => items.iter().map(words).collect::<Vec<_>>().join(","),
        _ => "-".into(),
    }
}

/// Takes the percent signs of a query value back.
fn decoded(value: &str) -> String {
    let mut parts = value.split('%');
    let mut bytes = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        match part.split_at_checked(2).and_then(|(hex, rest)| Some((u8::from_str_radix(hex, 16).ok()?, rest))) {
            Some((byte, rest)) => {
                bytes.push(byte);
                bytes.extend_from_slice(rest.as_bytes());
            }
            None => bytes.extend_from_slice(part.as_bytes()),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `[method, path, query, headers, asker, body]`. Answers one line for each pair
/// of the headers and one for the asker. The query `set=VALUE` sets that cookie.
fn web(_state: &State, args: Args<'_>) -> Result<Reply, Error> {
    let Val::List(items) = args.to_val() else {
        return Err(Error::failed("args", "who.web takes a list"));
    };
    let [_, _, Val::Text(query), Val::List(headers), asker, _] = items.as_slice() else {
        return Err(Error::failed("args", "who.web takes six values"));
    };
    let mut text = String::new();
    for pair in headers {
        if let Val::List(pair) = pair {
            text.push_str(&pair.iter().map(words).collect::<Vec<_>>().join("="));
            text.push('\n');
        }
    }
    text.push_str("asker=");
    match asker {
        // The handle is left out: it never leaves the process.
        Val::List(asker) => text.push_str(&asker.iter().skip(1).map(words).collect::<Vec<_>>().join("/")),
        _ => text.push('-'),
    }
    let mut answered = vec![Val::list([Val::from("cache-control"), Val::from("max-age=60")])];
    if let Some(cookie) = query.strip_prefix("set=") {
        let cookie = decoded(cookie);
        answered.push(Val::list([Val::from("set-cookie"), Val::from(cookie.as_str())]));
    }
    Ok(Reply::Value(Val::list([
        Val::from(200i64),
        Val::List(answered),
        Val::from(text.into_bytes()),
    ])))
}

v2_sdk::export_module!(Who);
