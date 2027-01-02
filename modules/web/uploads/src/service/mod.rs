//! The services: `uploads.http/1`, the route of the clients, and
//! `uploads.finished/1`, the handler that takes a complete upload.

mod create;
mod finish;
mod part;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::State;
use crate::body::{Body, Pieces};
use crate::caller::{self, Caller};
use crate::layout::{self, Found};
use crate::settings::Config;
use crate::store::Files;
use crate::tus::{self, Answer, Asked};
use crate::writers::Writer;

#[cfg(test)]
pub(crate) use finish::finish;

/// The files of one upload of the caller. `None`: there is no such upload.
pub(crate) async fn load(files: &impl Files, who: &Caller, id: &str) -> Result<Option<Found>, Error> {
    if !layout::id_ok(id) {
        return Ok(None);
    }
    let folder = format!("{}/{id}", who.folder);
    let listed = files.list(&who.asker, &folder).await?;
    let found = layout::uploads(&who.folder, &listed).remove(id);
    Ok(found.filter(|found| found.info.is_some()))
}

pub(crate) async fn remove(files: &impl Files, who: &Caller, found: &Found) -> Result<(), Error> {
    delete_all(files, who, &found.removal()).await?;
    let first = found.files.first();
    if let Some((folder, _)) = first.and_then(|path| path.rsplit_once('/')) {
        // A `PATCH` that runs may have written a part meanwhile.
        clear(files, who, folder).await?;
        if let (Some((expires, _)), Some((_, id))) = (found.info, folder.rsplit_once('/')) {
            crate::sweep::forget(files, expires, id).await;
        }
    }
    Ok(())
}

/// Removes every file of the folder of one upload.
async fn clear(files: &impl Files, who: &Caller, folder: &str) -> Result<(), Error> {
    let left = files.list(&who.asker, folder).await?;
    delete_all(files, who, &left).await
}

async fn delete_all(files: &impl Files, who: &Caller, paths: &[String]) -> Result<(), Error> {
    for path in paths {
        match files.delete(&who.asker, path).await {
            // Another request removed it first.
            Err(error) if error.code() == "E_NOT_FOUND" => {}
            other => other?,
        }
    }
    Ok(())
}

/// Answers one request of a client. `now` is in seconds.
pub(crate) async fn serve(
    files: &impl Files,
    config: &Config,
    who: &Caller,
    asked: Asked,
    body: &mut impl Body,
    now: u64,
) -> Result<Answer, Error> {
    if asked.method == "OPTIONS" {
        return Ok(Answer::new(204)
            .header("tus-version", tus::VERSION)
            .header("tus-max-size", config.max_size)
            .header("tus-extension", "creation,expiration,termination"));
    }
    // Also a guard against other websites: a browser asks before it sends this.
    if asked.version.as_deref() != Some(tus::VERSION) {
        return Ok(Answer::refuse(412, "send Tus-Resumable: 1.0.0").header("tus-version", tus::VERSION));
    }
    if asked.method == "POST" {
        return create::create(files, config, who, asked, body, now).await;
    }
    // Before the upload is read, so that the offset is the one that it will have.
    let writer = match asked.method == "PATCH" && layout::id_ok(&asked.id) {
        true => Some(Writer::take(&who.sender(), &asked.id).await),
        false => None,
    };
    let Some(found) = load(files, who, &asked.id).await? else {
        return Ok(Answer::refuse(404, "there is no such upload"));
    };
    let (expires, length) = found.info.unwrap_or_default();
    if asked.method == "DELETE" {
        remove(files, who, &found).await?;
        return Ok(Answer::new(204));
    }
    if expires <= now {
        remove(files, who, &found).await?;
        return Ok(Answer::refuse(410, "the upload is too old. Start a new one"));
    }
    match (&*asked.method, &writer) {
        ("HEAD", _) => part::head(files, who, &asked.id, &found, expires, length).await,
        ("PATCH", Some(writer)) => {
            let id = asked.id.clone();
            let answer = part::patch(files, who, &found, asked, body, writer, (expires, length)).await;
            // Removed while the bytes arrived: what was written since goes too.
            if load(files, who, &id).await?.is_none() {
                clear(files, who, &format!("{}/{id}", who.folder)).await?;
                return Ok(Answer::refuse(404, "there is no such upload"));
            }
            answer
        }
        _ => Ok(Answer::refuse(405, "use POST, HEAD, PATCH or DELETE")),
    }
}

pub(crate) fn http(call: Call<std::sync::Arc<State>>) -> Work {
    let state = call.instance().clone();
    let read = |args: Args<'_>| Ok((caller::of(&args, 4, &state.config.permission)?, tus::read(args)?));
    let read = call.args().and_then(read);
    Box::pin(async move {
        let (who, asked) = read?;
        // Held while the client sends.
        let _slot = match asked.body {
            Some(_) => match state.sending.take(&who.sender()) {
                Some(slot) => Some(slot),
                None => return Ok(Reply::Value(Answer::refuse(429, "too many uploads run at once").value())),
            },
            None => None,
        };
        let mut body = Pieces { ask: state.body, number: asked.body };
        let answer = serve(&state.store, &state.config, &who, asked, &mut body, crate::date::now()).await?;
        Ok(Reply::Value(answer.value()))
    })
}

/// `uploads.finished/1`: `[asker, id]` -> `[path, name, type, size]`.
pub(crate) fn finished(call: Call<std::sync::Arc<State>>) -> Work {
    let state = call.instance().clone();
    let read = call.args().and_then(|args| {
        Ok((caller::of(&args, 0, &state.config.permission)?, args.text(1)?.to_owned()))
    });
    Box::pin(async move {
        let (who, id) = read?;
        let done = finish::finish(&state.store, &who, &id, crate::date::now()).await?;
        let items = [Val::Text(done.path), Val::Text(done.name), Val::Text(done.kind)];
        let size = Val::Int(i64::try_from(done.size).unwrap_or(i64::MAX));
        Ok(Reply::Value(Val::list(items.into_iter().chain([size]))))
    })
}
