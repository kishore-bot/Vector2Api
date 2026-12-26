//! `webhooks.http/1`, the route of the senders:
//! `[method, path, query, headers, asker, body]` -> `[status, headers, body]`.

use v2_db_use::Time;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::core::Shared;
use crate::inbound::{self, Answer};

struct Asked {
    sender: String,
    id: Option<String>,
    timestamp: Option<String>,
    signature: Option<String>,
    body: Vec<u8>,
}

/// A header that came twice counts as not given.
fn read(args: Args<'_>) -> Result<Asked, Error> {
    let query = args.text(2)?;
    let sender = query.split('&').find_map(|part| part.strip_prefix("sender=")).unwrap_or("");
    let body = if args.is_null(5) { Vec::new() } else { args.bytes(5)?.to_vec() };
    let mut asked = Asked { sender: sender.to_owned(), id: None, timestamp: None, signature: None, body };
    let headers = args.list(3)?;
    let mut seen = Vec::with_capacity(headers.len());
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        let (name, value) = (pair.text(0)?, pair.text(1)?);
        let slot = match name {
            "webhook-id" => &mut asked.id,
            "webhook-timestamp" => &mut asked.timestamp,
            "webhook-signature" => &mut asked.signature,
            _ => continue,
        };
        *slot = (!seen.contains(&name)).then(|| value.to_owned());
        seen.push(name);
    }
    Ok(asked)
}

fn answer(status: i64, text: &str) -> Reply {
    let body = if text.is_empty() {
        Val::Null
    } else {
        Val::Bytes(format!(r#"{{"error":{{"code":"refused","message":"{text}"}}}}"#).into_bytes())
    };
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let mut headers = vec![header("cache-control", "no-store")];
    if !text.is_empty() {
        headers.push(header("content-type", "application/json"));
    }
    Reply::Value(Val::list([Val::Int(status), Val::list(headers), body]))
}

pub(crate) fn http(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(read);
    Box::pin(async move {
        let asked = asked?;
        let message = inbound::Call {
            sender: &asked.sender,
            id: asked.id.as_deref(),
            timestamp: asked.timestamp.as_deref(),
            signature: asked.signature.as_deref(),
            body: &asked.body,
        };
        Ok(match inbound::receive(&*core, &core.sealer, message, Time::now()).await {
            Ok(Answer::Taken) => answer(204, ""),
            Ok(Answer::Refused) => answer(401, "the call is not accepted"),
            Ok(Answer::NotText) => answer(400, "the body must be UTF-8 text"),
            // The sender tries again later.
            Err(error) => {
                core.warn(&format!("webhooks: an incoming call was not stored ({})", error.code()));
                answer(503, "try again later")
            }
        })
    })
}
