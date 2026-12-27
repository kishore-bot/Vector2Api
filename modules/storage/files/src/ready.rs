//! `files.ready/1`, asked once at each start of the server. WebDAV locks live in
//! the memory of one process, so with several workers a lock would not hold.

use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::State;

/// `engine.about/1` answers `[flavor, workers, ..]`.
pub(crate) fn check(dav: bool, about: &Val) -> Result<(), Error> {
    let Val::List(items) = about else {
        return Err(Error::failed("engine", "engine.about/1 gave an answer of an unknown form"));
    };
    match items.get(1) {
        Some(Val::Int(workers)) if dav && *workers > 1 => Err(Error::refused(
            "bad_settings",
            "[files] dav needs [server] workers = 1, because WebDAV locks are kept in one process. \
             Set workers = 1, or remove dav",
        )),
        Some(Val::Int(_)) => Ok(()),
        _ => Err(Error::failed("engine", "engine.about/1 gave no number of workers")),
    }
}

pub(crate) fn ready(call: Call<std::sync::Arc<State>>) -> Work {
    let state = call.instance().clone();
    Box::pin(async move {
        let Reply::Value(about) = state.about.ask(Val::list([])).await? else {
            return Err(Error::failed("engine", "engine.about/1 gave no answer"));
        };
        check(state.config.dav.is_some(), &about)?;
        Ok(Reply::Nothing)
    })
}
