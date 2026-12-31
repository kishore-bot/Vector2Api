//! The side that gives a flow: `POST /v2/flow` answers with frames, and the app
//! fills them with `remote.item/1` and `remote.end/1`. One frame waits at most,
//! so the pace of the reader holds the method.

use std::sync::{Arc, OnceLock};
use std::task::Poll;

use bytes::Bytes;
use http::StatusCode;
use tokio::sync::mpsc;
use v2_core::{Parts, Response};
use v2_sdk::{Call, Reply, Work};

use crate::check::check;
use crate::frames;
use crate::listener::{Shared, failure};
use crate::state::{Item, Running, State};

/// Lives in the body of the answer. Dropped when the peer leaves, or after the
/// last frame.
struct Open {
    running: Arc<OnceLock<Running>>,
    id: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(running) = self.running.get()
            && running.flows.close(self.id)
        {
            // No frame ended it, so the method still runs.
            let _ = running.cancels.send(self.id);
        }
    }
}

pub(crate) fn serve(shared: &Shared, headers: &http::HeaderMap, body: &[u8]) -> Result<Response, Response> {
    let checked = check(shared, headers, body, true)?;
    let unavailable = |why: &str| failure(StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE", why, true);
    let running = checked.running;
    let id = running.id();
    let (sender, mut frames) = mpsc::channel(1);
    if !running.flows.open(id, &checked.peer, shared.max_flows, sender) {
        return Err(unavailable("too many open flows of this service"));
    }
    let open = Open { running: shared.running.clone(), id };
    let mut job = checked.job(id, body);
    job.idle_ms = shared.flow_idle * 1000;
    running
        .queue
        .try_send(Item::Flow(Box::new(job)))
        .map_err(|_| {
            // It never ran, so there is nothing to cancel.
            running.flows.finish(id);
            unavailable("too many calls wait")
        })?;
    let parts = Parts::new(Bytes::new(), move |cx| {
        let _ = &open;
        match frames.poll_recv(cx) {
            Poll::Ready(Some(frame)) => Poll::Ready(Some(Ok(frame))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    });
    Ok(Response::empty(StatusCode::OK).parts(parts))
}

/// Whether the stop of the app has begun.
async fn stopping(call: &Call<State>) -> bool {
    tokio::select! {
        biased;
        () = call.host().stopping() => true,
        () = std::future::ready(()) => false,
    }
}

/// A flow that ends because this service stops is no normal end.
pub(crate) fn stopped() -> Bytes {
    frames::error("E_UNAVAILABLE", "the service is stopping, so the flow ended early")
}

/// `[id, json]`: one item. False: nobody reads any more.
pub(crate) fn item(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let (id, json) = (args.int(0)? as u64, args.bytes(1)?);
        let running = call.instance().running()?;
        let too_large = json.len() > call.instance().config.max_message;
        let stop = stopping(&call).await;
        // The last frame takes the sender away.
        let sender = match stop || too_large {
            true => running.flows.finish(id),
            false => running.flows.sender(id),
        };
        let Some(sender) = sender else {
            return Ok(Reply::Value(false.into()));
        };
        let frame = if stop {
            stopped()
        } else if too_large {
            frames::error("E_TOO_LARGE", "an item is larger than [remote] max_message")
        } else {
            frames::item(json)
        };
        let sent = sender.send(frame).await.is_ok();
        Ok(Reply::Value((sent && !stop && !too_large).into()))
    })
}

/// `[id, code, message]`: the end of the flow, or its error.
pub(crate) fn end(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let (id, code, message) = (args.int(0)? as u64, args.text(1)?, args.text(2)?);
        let running = call.instance().running()?;
        let stop = stopping(&call).await;
        if let Some(sender) = running.flows.finish(id) {
            let frame = match code {
                "" if stop => stopped(),
                "" => frames::end(),
                code => frames::error(code, message),
            };
            let _ = sender.send(frame).await;
        }
        Ok(Reply::Nothing)
    })
}
