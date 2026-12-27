//! Fixture `echo`: a session that first says who it serves (`room protocol user
//! greeting`), then sends every message back. The text `close` closes with 4000
//! through `engine.session_close/1`, `return` answers 4001, `refuse` fails.

use v2_sdk::{Ask, Call, Error, Host, Module, NoSettings, Reply, Service, Val, Work};

pub struct Echo;

pub struct State {
    next: Ask,
    send: Ask,
    close: Ask,
}

impl Module for Echo {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "echo";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[Service::later("echo.session/1", session)];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        let uses = host.uses();
        Ok(State { next: uses.ask(0)?, send: uses.ask(1)?, close: uses.ask(2)? })
    }
}

fn odd() -> Error {
    Error::failed("engine", "the engine answered in an unknown form")
}

fn session(call: Call<State>) -> Work {
    Box::pin(async move {
        // [path values, headers, asker, session, protocol]
        let args = call.args()?;
        let path = args.list(0)?;
        let room = if path.is_empty() { "" } else { path.text(0)? };
        let headers = args.list(1)?;
        let greeting = if headers.is_empty() { "" } else { headers.list(0)?.text(1)? };
        let user = if args.is_null(2) { "" } else { args.list(2)?.text(2)? };
        let number = args.int(3)?;
        let protocol = if args.is_null(4) { "" } else { args.text(4)? };
        let hello = format!("{room} {protocol} {user} {greeting}").into_bytes();
        let state = call.instance();
        let send = |text: bool, body: Vec<u8>| {
            state.send.ask(Val::list([Val::Int(number), Val::Bool(text), Val::Bytes(body)]))
        };
        send(true, hello).await?;
        loop {
            let Reply::Value(Val::List(items)) = state.next.ask(Val::list([Val::Int(number)])).await? else {
                // NULL: the session is over.
                return Ok(Reply::Nothing);
            };
            let Ok([Val::Bool(text), Val::Bytes(body)]) = <[Val; 2]>::try_from(items) else {
                return Err(odd());
            };
            match body.as_slice() {
                b"close" => {
                    let args = Val::list([Val::Int(number), Val::Int(4000)]);
                    state.close.ask(args).await?;
                }
                b"return" => return Ok(Reply::Value(Val::Int(4001))),
                b"refuse" => return Err(Error::refused("E_FORBIDDEN", "no")),
                _ => {
                    send(text, body).await?;
                }
            }
        }
    })
}

v2_sdk::export_module!(Echo);
