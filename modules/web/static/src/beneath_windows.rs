//! `v2-beneath` opens one folder after the other and refuses links.

use std::path::Path;
use std::time::UNIX_EPOCH;

use v2_sdk::Error;

use super::{Opened, Stamp};

#[expect(clippy::unnecessary_wraps, reason = "Linux may refuse")]
pub(crate) fn usable() -> Result<(), Error> {
    Ok(())
}

/// The regular file `name` below `dir`. `None`: there is none that may be served.
pub(crate) fn file(dir: &Path, name: &str) -> Option<Opened> {
    let (file, meta) = v2_beneath::file(dir, name)?;
    let since = meta.modified().ok()?.duration_since(UNIX_EPOCH).unwrap_or_default();
    let modified = (i64::try_from(since.as_secs()).ok()?, i64::from(since.subsec_nanos()));
    // The number of a file needs an unstable call; the time has steps of 100 ns.
    Some(Opened { file, stamp: Stamp { modified, size: meta.len(), node: 0 } })
}
