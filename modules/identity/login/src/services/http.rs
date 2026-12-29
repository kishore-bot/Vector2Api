//! `login.http/1`, and the two services of the start.

use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Work};

use crate::flows::ended::read_ended;
use crate::flows::rotate;
use crate::services::background;
use crate::state::State;
use crate::web::{self, request::Request};

pub(crate) fn http(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let request = Request::read(call.args()?)?;
        Ok(web::answer(call.instance(), &request).await.into_reply())
    })
}

/// `login.load/1`: the tables reach the database module.
pub(crate) fn load(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        call.instance().store.load().await.map_err(|error| failed(&format!("{error:?}")))?;
        Ok(Reply::Nothing)
    })
}

/// `login.ready/1`: called once at each start, before the port is open. The
/// tables are read, the API keys for the first time, and the background work starts.
pub(crate) fn ready(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = Arc::clone(call.instance());
        state.store.load().await.map_err(|error| failed(&format!("{error:?}")))?;
        let read = if state.config.api_keys {
            state.keys.renew(&*state.store).await.map(drop)
        } else {
            state.store.account_by_name("").await.map(drop)
        };
        read.map_err(|error| failed(&format!("{error:?}")))?;
        // Never start without them: it would sign with a key that was replaced.
        rotate::read(&state).await.map_err(|why| failed(&why))?;
        // A table that cannot be read says so in the log; the start goes on.
        read_ended(&state).await;
        state.hashing.dummy(state.cost()).await.map_err(|fault| failed(fault.message()))?;
        call.background(background::ended(Arc::clone(&state)))?;
        call.background(background::keys(Arc::clone(&state)))?;
        call.background(background::signing(Arc::clone(&state)))?;
        call.background(background::clean(state))?;
        Ok(Reply::Nothing)
    })
}

fn failed(why: &str) -> Error {
    Error::failed("not_ready", format!("login: the tables cannot be used: {why}. Run `vector2 migrate` to make them"))
}
