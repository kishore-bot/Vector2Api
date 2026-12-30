//! `/metrics`, `/healthz` and `/readyz`. The engine mounts only those that
//! `[pulse]` switches on. Arguments: `[method, path, query, headers, asker, body]`.

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::State;
use crate::command::snapshots;
use crate::ready::Found;
use crate::{prometheus, ready};

fn answer(status: i64, kind: &str, body: String, more: Option<(&str, &str)>) -> Reply {
    let headers = [Some(("content-type", kind)), more];
    let headers = headers.into_iter().flatten();
    let headers = headers.map(|(name, value)| Val::list([Val::from(name), Val::from(value)]));
    Reply::Value(Val::list([Val::from(status), Val::list(headers), Val::from(body.into_bytes())]))
}

fn plain(status: i64, body: &str) -> Reply {
    answer(status, "text/plain; charset=utf-8", body.to_owned(), None)
}

/// Who may read `/metrics`: one with the permission, or with `[pulse] local` a caller
/// on this computer.
/// `permissions` is `None` without a verified caller. `Err` is the status of the refusal.
pub(crate) fn allowed(local: bool, permissions: Option<&[&str]>, wanted: &str) -> Result<(), i64> {
    match permissions {
        _ if local => Ok(()),
        None => Err(401),
        Some(held) if held.contains(&wanted) => Ok(()),
        Some(_) => Err(403),
    }
}

/// Whether this caller may see what the app measures. The outer error is a
/// broken call, the inner one the status of the refusal.
fn caller(state: &State, args: Args<'_>) -> Result<Result<(), i64>, Error> {
    let headers = args.list(3)?;
    let mut local = false;
    for at in 0..headers.len() {
        // Made by the engine; a header of this name from a client never arrives.
        local |= headers.list(at)?.text(0)? == "vector-local";
    }
    let permissions = if args.is_null(4) {
        None
    } else {
        let names = args.list(4)?.list(3)?;
        Some((0..names.len()).map(|at| names.text(at)).collect::<Result<Vec<_>, _>>()?)
    };
    Ok(allowed(local, permissions.as_deref(), &state.config.permission))
}

fn metrics(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    Ok(match caller(state, args)? {
        Ok(()) => answer(200, prometheus::CONTENT_TYPE, prometheus::text(&snapshots(state)), None),
        Err(401) => answer(401, "text/plain", "a token is needed\n".into(), Some(("www-authenticate", "Bearer"))),
        Err(status) => plain(status, "this token may not read the metrics\n"),
    })
}

/// The answer of `/readyz`. The names of the databases are for a caller who may
/// see the numbers; anybody else reads one word.
pub(crate) fn readiness(found: Option<&Found>, may_see: bool) -> (i64, String) {
    let Some(found) = found else {
        return (503, "not ready\n".to_owned());
    };
    let (status, first) = if found.down.is_empty() { (200, "ready\n") } else { (503, "not ready\n") };
    let mut body = first.to_owned();
    if may_see {
        for entry in &found.down {
            body.push_str(&format!("no answer: {}\n", ready::name(entry)));
        }
        for entry in &found.slow {
            body.push_str(&format!("slow: {}\n", ready::name(entry)));
        }
    }
    (status, body)
}

pub(crate) fn service(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        // The arguments are borrowed, so they are read before anything waits.
        let (path, may_see) = {
            let args = call.args()?;
            match args.text(1)? {
                "/healthz" => return Ok(plain(200, "ok\n")),
                "/metrics" => return metrics(state, args),
                "/readyz" => ("/readyz", caller(state, args)?.is_ok()),
                _ => ("", false),
            }
        };
        if path.is_empty() {
            return Ok(plain(404, "not found\n"));
        }
        let found = ready::look(&call).await;
        let (status, body) = readiness(found.as_ref(), may_see);
        Ok(plain(status, &body))
    })
}
