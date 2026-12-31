//! Old uploads of all users are removed once an hour, not only when their owner
//! starts a new one. Work of the module has no request, so each upload is written
//! down under a tenant of the module's own, which no login gives: the name starts
//! with the control character 1.
//!
//! ```text
//! _index/HOUR/ID   "expires\nuser folder\ntenant", HOUR the hour it expires in
//! ```

use v2_sdk::{Error, Val};

use crate::caller::Caller;
use crate::layout;
use crate::service::{load, remove};
use crate::store::Files;

const SYSTEM: &str = "\u{1}uploads";
/// Hours back that each run looks, so a server that was off catches up.
const LOOK_BACK: u64 = 14 * 24;

/// An asker that the module makes itself, to reach the files of `tenant`.
pub(crate) fn asker(tenant: &str) -> Val {
    Val::list([Val::Int(0), Val::from(tenant), Val::from(""), Val::list([])])
}

fn entry(expires: u64, id: &str) -> String {
    format!("_index/{}/{id}", expires / 3600)
}

/// Writes down that the upload `id` of `who` expires at `expires`.
pub(crate) async fn note(files: &impl Files, who: &Caller, id: &str, expires: u64) -> Result<(), Error> {
    let line = format!("{expires}\n{}\n{}", who.folder, who.tenant);
    files.put(&asker(SYSTEM), &entry(expires, id), line.into_bytes()).await
}

/// Removes the note of an upload that is gone, so that an hour holds notes of
/// uploads that are there. One that stays is removed by the hourly run.
pub(crate) async fn forget(files: &impl Files, expires: u64, id: &str) {
    let _ = files.delete(&asker(SYSTEM), &entry(expires, id)).await;
}

/// A file that another worker removed first is no failure.
pub(crate) fn gone_is_fine(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Err(error) if error.code() == "E_NOT_FOUND" => Ok(()),
        other => other,
    }
}

/// Removes the upload of one note, when it has expired.
async fn one(files: &impl Files, path: &str, now: u64) -> Result<(), Error> {
    let system = asker(SYSTEM);
    let Some(id) = path.rsplit('/').next().filter(|id| layout::id_ok(id)) else { return Ok(()) };
    let text = String::from_utf8(files.get(&system, path).await?).unwrap_or_default();
    let mut lines = text.splitn(3, '\n');
    let (Some(expires), Some(folder), Some(tenant)) = (lines.next(), lines.next(), lines.next()) else {
        return Ok(());
    };
    if expires.parse::<u64>().is_ok_and(|expires| expires > now) {
        return Ok(());
    }
    let who = Caller { asker: asker(tenant), folder: folder.to_owned(), tenant: tenant.to_owned() };
    if let Some(found) = load(files, &who, id).await? {
        remove(files, &who, &found).await?;
    }
    gone_is_fine(files.delete(&system, path).await)
}

/// Removes what has expired by `now`, of every tenant. A failure of one upload
/// or one hour does not stop the others; the first is returned at the end.
pub(crate) async fn run(files: &impl Files, now: u64) -> Result<(), Error> {
    let system = asker(SYSTEM);
    let hour = now / 3600;
    let mut failed = None;
    for hour in hour.saturating_sub(LOOK_BACK)..=hour {
        let notes = match files.list(&system, &format!("_index/{hour}")).await {
            Ok(notes) => notes,
            Err(error) => {
                failed.get_or_insert(error);
                continue;
            }
        };
        for path in notes {
            if let Err(error) = gone_is_fine(one(files, &path, now).await) {
                failed.get_or_insert(error);
            }
        }
    }
    failed.map_or(Ok(()), Err)
}
