//! The four services. Each parses its arguments at once, so that a wrong argument is
//! answered without any work, and then returns the future that does the call. The
//! future owns what it needs; it does not borrow the call.

use v2_sdk::{Call, Error, Reply, Work};

use crate::answer;
use crate::call;
use crate::cells::{self, ChatArgs};
use crate::gateway::Gateway;
use crate::prepare;
use crate::stream_run::{self, Step};
use crate::streams::Streams;
use std::sync::Arc;

fn failed_now(error: Error) -> Work {
    Box::pin(async move { Err(error) })
}

/// `ai.chat/1`: one whole answer.
pub(crate) fn chat(call: Call<Gateway>) -> Work {
    let parsed = call.args().and_then(|args| cells::chat_args(&args));
    let gateway = call.instance().clone();
    let ChatArgs { asker, profile, plan } = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return failed_now(error),
    };
    Box::pin(async move {
        let inner = gateway.inner();
        let prepared = prepare::chat(&inner.settings, &inner.ledger, &inner.upstreams, asker.as_ref(), &profile, plan)?;
        let reply = call::chat(&inner.client, prepared).await?;
        Ok(Reply::Value(answer::chat(reply)))
    })
}

/// `ai.stream/1`: opens a stream and gives its number.
pub(crate) fn stream(call: Call<Gateway>) -> Work {
    let parsed = call.args().and_then(|args| cells::chat_args(&args));
    let gateway = call.instance().clone();
    let ChatArgs { asker, profile, plan } = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return failed_now(error),
    };
    Box::pin(async move {
        let inner = gateway.inner();
        inner.streams.reserve_place()?;
        let prepared = prepare::chat(&inner.settings, &inner.ledger, &inner.upstreams, asker.as_ref(), &profile, plan)?;
        let id = stream_run::open(&inner.client, &inner.streams, prepared, asker.clone()).await?;
        Ok(Reply::Value(answer::number(id)))
    })
}

/// `ai.next/1`: the next text of a stream, or its whole answer at the end. `close` ends it, with no answer.
pub(crate) fn next(call: Call<Gateway>) -> Work {
    let parsed = call.args().and_then(|args| cells::next_args(&args));
    let gateway = call.instance().clone();
    let args = match parsed {
        Ok(args) => args,
        Err(error) => return failed_now(error),
    };
    Box::pin(async move {
        let streams: Arc<Streams> = Arc::clone(&gateway.inner().streams);
        if args.close {
            streams.close(args.stream, args.asker.as_ref())?;
            return Ok(Reply::Nothing);
        }
        match stream_run::next(&streams, args.stream, args.asker.as_ref()).await? {
            Step::Piece(text) => Ok(Reply::Value(answer::text(text))),
            Step::End(reply) => Ok(Reply::Value(answer::chat(reply))),
        }
    })
}

/// `ai.embed/1`: one vector per text, as little-endian f32 bytes.
pub(crate) fn embed(call: Call<Gateway>) -> Work {
    let parsed = call.args().and_then(|args| cells::embed_args(&args));
    let gateway = call.instance().clone();
    let args = match parsed {
        Ok(args) => args,
        Err(error) => return failed_now(error),
    };
    Box::pin(async move {
        let inner = gateway.inner();
        let prepared = prepare::embed(&inner.settings, &inner.ledger, &inner.upstreams, args.asker.as_ref(), &args.profile, &args.texts)?;
        let vectors = call::embed(&inner.client, prepared).await?;
        Ok(Reply::Value(answer::vectors(&vectors)))
    })
}
