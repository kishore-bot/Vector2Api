//! Names that differ only in upper and lower case. Windows and macOS usually keep the
//! case of a name and do not tell two apart by it: there `a.txt` and `A.txt` are one
//! file, and a move that copies and then deletes would delete what it has copied.

use v2_sdk::Error;

use super::Answer;
use crate::caller::Caller;
use crate::store::Files;

/// As such a disk compares names.
pub(super) fn folded(name: &str) -> String {
    name.to_lowercase()
}

/// Two names, but one file on a disk that does not look at the case.
pub(super) fn only_case(key: &str, to: &str) -> bool {
    key != to && folded(key) == folded(to)
}

/// Whether `to` is there under exactly this name. A look at the file itself would
/// find the other case too, so the names of its folder are read.
pub(super) async fn exact(files: &impl Files, who: &Caller, to: &str) -> Result<bool, Error> {
    let folder = to.rsplit_once('/').map_or("", |(folder, _)| folder);
    let below = format!("{to}/");
    Ok(files.list(&who.asker, folder).await?.iter().any(|path| path == to || path.starts_with(&below)))
}

/// Moves by way of another name, so that at each moment one whole copy is there. If
/// this stops half way, the files lie under that name.
pub(super) async fn rename(
    files: &impl Files,
    who: &Caller,
    key: &str,
    to: &str,
    sources: &[(String, u64)],
) -> Result<Answer, Error> {
    let aside = format!("{to}.moving");
    if files.size(&who.asker, &aside).await?.is_some() || !files.list(&who.asker, &aside).await?.is_empty() {
        return Ok(Answer::text(409, "a file or folder with this name and .moving at its end is there. Move it first"));
    }
    let under = |start: &str, path: &str| format!("{start}{}", &path[key.len()..]);
    for (path, _) in sources {
        files.copy(&who.asker, path, &under(&aside, path)).await?;
    }
    // All of them first: a folder that is empty goes, and with it its old name.
    for (path, _) in sources {
        files.delete(&who.asker, path).await?;
    }
    for (path, _) in sources {
        files.copy(&who.asker, &under(&aside, path), &under(to, path)).await?;
    }
    for (path, _) in sources {
        files.delete(&who.asker, &under(&aside, path)).await?;
    }
    Ok(Answer::new(201))
}
