//! `static.http/1`, the route of the folders:
//! `[method, path, query, headers, asker, body, [entry, rest]]` ->
//! `[status, headers, body]`.

use std::fs::File;
use std::os::unix::fs::FileExt;

use v2_sdk::{Args, Call, Error, Out, Reply, Val, Work};

use crate::State;
use crate::answer::{self, Answer, Asked, Body};
use crate::name;

/// Bytes of one piece of a big file.
const PIECE: u64 = 64 << 10;

/// The entry and the rest of the path, which the engine matched.
fn read(args: Args<'_>) -> Result<(String, String, Asked), Error> {
    let method = args.text(0)?;
    if method != "GET" && method != "HEAD" {
        return Err(missing());
    }
    let mut asked = Asked { head: method == "HEAD", ..Asked::default() };
    let headers = args.list(3)?;
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        let slot = match pair.text(0)? {
            "if-none-match" => &mut asked.if_none_match,
            "if-range" => &mut asked.if_range,
            "range" => &mut asked.range,
            "accept-encoding" => &mut asked.accept_encoding,
            _ => continue,
        };
        match slot {
            // Two header lines are one list.
            Some(held) => {
                held.push(',');
                held.push_str(pair.text(1)?);
            }
            None => *slot = Some(pair.text(1)?.to_owned()),
        }
    }
    let matched = args.list(6)?;
    Ok((matched.text(0)?.to_owned(), matched.text(1)?.to_owned(), asked))
}

/// The 404 of the app.
fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "not found")
}

pub(crate) fn http(call: Call<State>) -> Work {
    let config = call.instance().config.clone();
    let cache = call.instance().cache.clone();
    let asked = call.args().and_then(read);
    Box::pin(async move {
        let (entry, rest, asked) = asked?;
        let found = tokio::task::spawn_blocking(move || {
            let mount = config.mounts.iter().find(|mount| mount.entry == entry)?;
            name::servable(&rest).then(|| answer::of(&config, &cache, mount, &rest, &asked))?
        })
        .await
        .map_err(|_| Error::failed("disk", "a disk job stopped; see the log"))?;
        Ok(reply(found.ok_or_else(missing)?))
    })
}

fn reply(answer: Answer) -> Reply {
    let headers = answer.headers.into_iter().map(|(name, value)| Val::list([Val::from(name), Val::Text(value)]));
    let head = vec![Val::Int(answer.status), Val::list(headers)];
    let body = match answer.body {
        Body::None => Val::Null,
        Body::Bytes(bytes) => Val::Bytes(bytes),
        Body::Flow(file, start, length) => {
            return Reply::with_flow(head, move |out| Box::pin(pieces(file, start, length, out))).buffer(4);
        }
    };
    Reply::Value(Val::list(head.into_iter().chain([body])))
}

/// Sends `length` bytes from `start`, one piece in memory at a time. A file that
/// got shorter ends the flow with an error, never like a whole answer.
async fn pieces(mut file: File, mut start: u64, mut length: u64, mut out: Out) -> Result<Reply, Error> {
    let failed = || Error::failed("disk", "a file could not be read to its end");
    while length > 0 {
        let size = usize::try_from(length.min(PIECE)).map_err(|_| failed())?;
        let (held, piece) = tokio::task::spawn_blocking(move || {
            let mut piece = vec![0; size];
            let read = file.read_exact_at(&mut piece, start);
            (file, read.map(|()| piece))
        })
        .await
        .map_err(|_| failed())?;
        file = held;
        out.send(Val::Bytes(piece.map_err(|_| failed())?)).await?;
        start += size as u64;
        length -= size as u64;
    }
    Ok(Reply::Nothing)
}
