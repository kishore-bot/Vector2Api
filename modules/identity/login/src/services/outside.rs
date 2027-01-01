//! `login.oauth*/1`: what the module `oauth` asks. Private: the app cannot.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value};
use v2_sdk::{Args, Call, Error, Level, Reply, Val, Work};

use crate::fault::Fault;
use crate::flows::outside::{self, Given, Grant};
use crate::settings::Dpop;
use crate::state::State;

fn odd() -> Error {
    Error::failed("args", "login.oauth got arguments of another form")
}

fn refused(state: &State, fault: &Fault) -> Error {
    if let Fault::Internal(why) = fault {
        (state.log)(Level::Error, &format!("login: {why}"));
    }
    Error::refused(fault.code(), fault.message())
}

fn names(args: &Args<'_>, index: usize) -> Result<Vec<String>, Error> {
    let list = args.list(index)?;
    (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect()
}

fn maybe<'a>(args: &Args<'a>, index: usize) -> Result<Option<&'a str>, Error> {
    if args.is_null(index) { Ok(None) } else { args.text(index).map(Some) }
}

/// `[metadata JSON, LIST of [program, tenant, permissions]]` ->
/// `[issuer or NULL, cookies, "off" | "optional" | "required", idle, longest, name]` (seconds).
/// Once, at the start.
pub(crate) fn told(call: Call<Arc<State>>) -> Work {
    let done = call.args().and_then(|args| {
        let state = call.instance();
        let metadata: Map<String, Value> = serde_json::from_str(args.text(0)?).map_err(|_| odd())?;
        let list = args.list(1)?;
        let mut programs = HashMap::new();
        for at in 0..list.len() {
            let one = list.list(at)?;
            programs.insert(one.text(0)?.to_owned(), (one.text(1)?.to_owned(), names(&one, 2)?));
        }
        state.outside.told(metadata, programs).map_err(|fault| refused(state, &fault))?;
        let config = &state.config;
        let dpop = match config.dpop {
            Dpop::Off => "off",
            Dpop::Optional => "optional",
            Dpop::Required => "required",
        };
        let issuer = config.issuer.as_deref().filter(|_| config.publish).map_or(Val::Null, Val::from);
        let times = [Val::Int(config.idle()), Val::Int(config.refresh), Val::from(config.name.as_str())];
        Ok(Reply::Value(Val::list([issuer, Val::Bool(config.cookie), Val::from(dpop)].into_iter().chain(times))))
    });
    Box::pin(async move { done })
}

/// `[tenant, user]` -> `[epoch, username]`, or NULL for one that may not sign in.
pub(crate) fn account(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let found = outside::account(call.instance(), args.text(0)?, args.text(1)?).await;
        let found = found.map_err(|fault| refused(call.instance(), &fault))?;
        Ok(Reply::Value(found.map_or(Val::Null, |(epoch, name)| Val::list([Val::Int(epoch), Val::Text(name)]))))
    })
}

fn given(found: Option<Given>) -> Reply {
    Reply::Value(found.map_or(Val::Null, |given| {
        Val::list([
            Val::from(given.access.expose()),
            Val::Int(given.seconds),
            given.id.map_or(Val::Null, |id| Val::from(id.expose())),
        ])
    }))
}

/// `[tenant, user, epoch, client, scope, sid, login time or NULL, key or NULL, seconds
/// left, openid, nonce or NULL]` -> `[access, seconds, id token or NULL]`, or NULL when
/// the account has ended the grant.
pub(crate) fn token(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let scope = names(&args, 4)?;
        let grant = Grant {
            tenant: args.text(0)?,
            user: args.text(1)?,
            epoch: args.int(2)?,
            client: args.text(3)?,
            scope: &scope,
            sid: args.text(5)?,
            authenticated: if args.is_null(6) { None } else { Some(args.int(6)?) },
            key: maybe(&args, 7)?,
            left: args.int(8)?,
        };
        let found = outside::person(call.instance(), &grant, args.bool(9)?, maybe(&args, 10)?).await;
        found.map(given).map_err(|fault| refused(call.instance(), &fault))
    })
}

/// `[program, scope, sid, key or NULL]` -> `[access, seconds, NULL]`, or NULL.
pub(crate) fn program(call: Call<Arc<State>>) -> Work {
    let done = call.args().and_then(|args| {
        let scope = names(&args, 1)?;
        let found = outside::program(call.instance(), args.text(0)?, &scope, args.text(2)?, maybe(&args, 3)?);
        found.map(given).map_err(|fault| refused(call.instance(), &fault))
    });
    Box::pin(async move { done })
}

/// `[sid]`: the access tokens of this grant count no more.
pub(crate) fn end(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        outside::end(call.instance(), call.args()?.text(0)?).await.map_err(|fault| refused(call.instance(), &fault))?;
        Ok(Reply::Nothing)
    })
}
