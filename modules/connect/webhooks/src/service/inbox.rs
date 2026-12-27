//! The paths of the webhooks, and the service that answers them:
//! `[method, path, query, headers, asker, body]` -> `[status, headers, body]`.

use v2_db_use::Time;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::core::{Core, Shared};
use crate::incoming::receive::{Answer, receive};
use crate::incoming::scheme::Headers;

struct Asked {
    path: String,
    sender: String,
    headers: Headers,
    body: Vec<u8>,
}

fn read(args: Args<'_>) -> Result<Asked, Error> {
    let query = args.text(2)?;
    let sender = query.split('&').find_map(|part| part.strip_prefix("sender=")).unwrap_or("").to_owned();
    let body = if args.is_null(5) { Vec::new() } else { args.bytes(5)?.to_vec() };
    let given = args.list(3)?;
    let mut headers = Headers::default();
    for at in 0..given.len() {
        let pair = given.list(at)?;
        headers.add(pair.text(0)?, pair.text(1)?);
    }
    Ok(Asked { path: args.text(1)?.to_owned(), sender, headers, body })
}

fn answer(status: i64, code: &str, text: &str) -> Reply {
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let mut headers = vec![header("cache-control", "no-store")];
    let body = if text.is_empty() {
        Val::Null
    } else {
        headers.push(header("content-type", "application/json"));
        let body = serde_json::json!({"error": {"code": code, "message": text}});
        Val::Bytes(body.to_string().into_bytes())
    };
    Reply::Value(Val::list([Val::Int(status), Val::list(headers), body]))
}

const CODE: &str = "E_WEBHOOK";

pub(crate) fn http(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(read);
    Box::pin(async move {
        let asked = asked?;
        let Some(hook) = core.hooks().and_then(|plan| plan.get(&asked.path)) else {
            return Ok(answer(404, CODE, "there is no webhook here"));
        };
        let taken = receive(&*core, &core.sealer, hook, &asked.sender, &asked.headers, &asked.body, Time::now());
        Ok(match taken.await {
            Ok(Answer::Taken) => answer(200, "", ""),
            Ok(Answer::Refused) => answer(401, CODE, "the signature is not right"),
            Ok(Answer::TooLarge) => answer(413, CODE, "the body is too large"),
            Ok(Answer::NotAnEvent) => answer(400, CODE, "send a JSON object with an event id"),
            Ok(Answer::Wrong(why)) => answer(422, CODE, &why),
            // The sender tries again later.
            Err(error) => {
                core.warn(&format!("webhooks: an incoming call was not stored ({})", error.code()));
                answer(503, CODE, "try again later")
            }
        })
    })
}

/// `webhooks.paths/1`: one public POST path for each `@webhook`. The signature is
/// the only credential, and the engine refuses a larger body with 413.
pub(crate) fn paths(core: &Shared, _: Args<'_>) -> Result<Reply, Error> {
    let plan = Core::planned(core)?;
    let pair = |key: &str, value: Val| Val::list([Val::from(key), value]);
    let rows = plan.into_iter().flat_map(|plan| plan.hooks()).map(|hook| {
        let headers = Val::list(hook.declared.scheme.headers().into_iter().map(Val::from));
        let options = Val::list([
            pair("headers", headers),
            pair("public", Val::Bool(true)),
            pair("rate", Val::from(hook.declared.rate.as_str())),
            pair("max_body", Val::Int(i64::try_from(hook.max_body).unwrap_or(i64::MAX))),
        ]);
        let path = Val::from(hook.declared.path.as_str());
        Val::list([Val::from("POST"), path, Val::from("webhooks.http/1"), options])
    });
    Ok(Reply::Value(Val::list(rows)))
}
