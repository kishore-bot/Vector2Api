//! `files.dav/1`: `[method, path, query, headers, asker, body]` ->
//! `[status, headers, body]`, with `[entry, rest]` after the body.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use super::{Answer, Body, Request, serve};
use crate::State;
use crate::body::Pieces;
use crate::caller::{self, Caller};

fn read(args: Args<'_>) -> Result<(Caller, Request), Error> {
    let who = caller::of(&args, 4)?;
    let rest = args.list(6)?.text(1)?.to_owned();
    let mut request = Request { method: args.text(0)?.to_owned(), rest, ..Request::default() };
    let headers = args.list(3)?;
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        let slot = match pair.text(0)? {
            "depth" => &mut request.depth,
            "destination" => &mut request.destination,
            "overwrite" => &mut request.overwrite,
            "if" => &mut request.if_header,
            "lock-token" => &mut request.lock_token,
            "timeout" => &mut request.timeout,
            "range" => &mut request.range,
            "host" => &mut request.host,
            _ => continue,
        };
        *slot = Some(pair.text(1)?.to_owned());
    }
    // A PUT has the number of its pieces in place of its body.
    if request.method == "PUT" {
        request.pieces = Some(args.int(5)?);
    } else if !args.is_null(5) {
        request.body = args.bytes(5)?.to_vec();
    }
    Ok((who, request))
}

async fn reply(state: &State, who: &Caller, answer: Answer) -> Result<Reply, Error> {
    let headers = answer.headers.into_iter().map(|(name, value)| Val::list([Val::from(name), Val::Text(value)]));
    let head = vec![Val::Int(answer.status), Val::list(headers)];
    let body = match answer.body {
        Body::None => Val::Null,
        Body::Bytes(bytes) => Val::Bytes(bytes),
        // Storage gives the flow, and the engine reads it from there.
        Body::Stream(path, span) => {
            let flow = state.store.stream(&who.asker, &path, span).await?;
            return Ok(Reply::giving(head, flow));
        }
    };
    Ok(Reply::Value(Val::list(head.into_iter().chain([body]))))
}

pub(crate) fn http(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(read);
    Box::pin(async move {
        let (who, request) = asked?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let mut body = Pieces { ask: state.body, number: request.pieces };
        let answer = serve(&state.store, &state.config, &state.dav, &who, request, &mut body, now).await?;
        reply(&state, &who, answer).await
    })
}
