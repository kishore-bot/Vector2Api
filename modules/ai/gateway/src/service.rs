//! The three services. Each parses its arguments at once, so that a wrong argument is
//! answered without any work, and then returns the future that does the call. The
//! future owns what it needs; it does not borrow the call.

use v2_sdk::{Args, Call, Error, Out, Reply, Val, Work};

use crate::answer;
use crate::call;
use crate::cells::{self, ChatArgs};
use crate::gateway::Gateway;
use crate::prepare;
use crate::stream_run;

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

/// `ai.stream/1`: the text of one answer, piece by piece, as a flow. A refusal
/// comes before the first piece. A reader that leaves drops this work, with its
/// provider connection, its seat and its place.
pub(crate) fn stream(call: Call<Gateway>, out: Out) -> Work {
    let parsed = call.args().and_then(|args| cells::chat_args(&args));
    let gateway = call.instance().clone();
    let ChatArgs { asker, profile, plan } = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return failed_now(error),
    };
    Box::pin(async move {
        let inner = gateway.inner();
        let _place = inner.streams.place()?;
        let prepared = prepare::chat(&inner.settings, &inner.ledger, &inner.upstreams, asker.as_ref(), &profile, plan)?;
        let open = stream_run::open(&inner.client, prepared).await?;
        stream_run::pour(open, out).await?;
        Ok(Reply::Nothing)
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

/// `[profile]` -> `[model, max_input]` of its embedding model, NULL when it has
/// none or no profile has this name. No provider is asked and no key is given.
pub(crate) fn embedding(gateway: &Gateway, args: Args<'_>) -> Result<Reply, Error> {
    let profile = gateway.inner().settings.profile(args.text(0)?);
    let route = profile.as_ref().and_then(|profile| profile.embed.as_ref());
    Ok(Reply::Value(route.map_or(Val::Null, |route| {
        let most = i64::try_from(route.max_input).unwrap_or(i64::MAX);
        Val::list([Val::from(route.model.as_str()), Val::Int(most)])
    })))
}

/// `[profile]` -> `[max_input, redacts]` of its chat model, NULL when no profile
/// has this name.
pub(crate) fn input(gateway: &Gateway, args: Args<'_>) -> Result<Reply, Error> {
    let profile = gateway.inner().settings.profile(args.text(0)?);
    Ok(Reply::Value(profile.map_or(Val::Null, |profile| {
        let most = i64::try_from(profile.chat.max_input).unwrap_or(i64::MAX);
        Val::list([Val::Int(most), Val::Bool(profile.redact_email || profile.redact_phone)])
    })))
}
