//! One whole call, from admitted to answered: send under the time limit, read the
//! answer, restore the redacted placeholders, and settle the books.

use v2_client::Client;
use v2_sdk::Error;

use crate::error::{deadline, refused, unavailable};
use crate::prepare::Prepared;
use crate::profile::Route;
use crate::wire::{Cost, Reported};
use crate::provider::{Reply, build_chat, build_embed, read_chat, read_embed};
use crate::restore;
use crate::send::{Failure, open};

/// The largest chat answer read from a provider (1.0.0 `_RESPONSE_BYTES`).
const CHAT_BYTES: usize = 1024 * 1024;
/// The largest embedding answer: a batch of 128 vectors of 1536 numbers does not fit in the chat limit.
const EMBED_BYTES: usize = 8 * 1024 * 1024;

/// The tokens and the cost that a chat call reserves, and that it settles with.
fn chat_reserve(route: &Route, max_output: u64) -> (u64, u64) {
    let tokens = route.max_input + max_output;
    let cost = route.input_price.saturating_mul(route.max_input).saturating_add(route.output_price.saturating_mul(max_output));
    (tokens, cost)
}

/// Runs one chat call to its end: the answer, or the error the caller sees.
pub(crate) async fn chat(client: &Client, prepared: Prepared) -> Result<Reply, Error> {
    let Prepared { profile, plan, max_output, redaction, probe, seat, unreported, .. } = prepared;
    let route = &profile.chat;
    let built = match build_chat(&route.endpoint(), &plan, max_output, false) {
        Ok(built) => built,
        Err(error) => {
            probe.release();
            seat.release();
            return Err(error);
        }
    };
    let bytes = tokio::time::timeout(profile.timeout, read_whole(client, route, &built, profile.retries, CHAT_BYTES)).await;
    let bytes = match bytes {
        Err(_) => {
            // The call ran out of time: its work may have started, so the seat is charged as reserved.
            probe.failure();
            drop(seat);
            return Err(deadline());
        }
        Ok(Err(failure)) => return Err(failure.end(probe, seat)),
        Ok(Ok(bytes)) => bytes,
    };
    let (reserved_tokens, reserved_cost) = chat_reserve(route, max_output);
    let mut reply = match read_chat(route.kind, &bytes) {
        Ok(reply) => reply,
        Err(error) => {
            probe.failure();
            seat.settle(reserved_tokens, reserved_cost);
            return Err(error);
        }
    };
    reply.usage = reply.usage.or(unreported);
    let usage = reply.usage;
    let tokens = usage.input.saturating_add(usage.output);
    let cost = usage.cost(route);
    if usage.input > route.max_input || usage.output > max_output {
        probe.failure();
        seat.settle(tokens, cost);
        return Err(unavailable());
    }
    probe.success();
    seat.settle(tokens, cost);
    if let Some(redaction) = &redaction {
        reply.text = redaction.restore(&reply.text);
        for call in &mut reply.calls {
            if let Some(restored) = restore::in_strings(&call.arguments, |text| redaction.restore(text)) {
                call.arguments = restored;
            }
        }
    }
    Ok(reply)
}

/// Sends a request and reads its whole body, within `limit` bytes.
async fn read_whole(
    client: &Client,
    route: &Route,
    built: &crate::provider::Built,
    retries: u32,
    limit: usize,
) -> Result<Vec<u8>, Failure> {
    let mut response = open(client, route, built, retries).await?;
    response.body().read_all(limit).await.map_err(|error| Failure::Failed(map_body(error)))
}

fn map_body(error: v2_client::Error) -> Error {
    match error.kind() {
        v2_client::Kind::TooLarge => refused("E_VALIDATION", "the model answer is larger than its limit"),
        _ => unavailable(),
    }
}

/// Runs one embedding call. The vectors come back in the order of the texts.
pub(crate) async fn embed(client: &Client, prepared: Prepared) -> Result<Vec<Vec<f32>>, Error> {
    let Prepared { profile, probe, seat, texts, .. } = prepared;
    let Some(route) = profile.embed.as_ref() else {
        probe.release();
        seat.release();
        return Err(refused("E_VALIDATION", "this profile has no embedding_model; set one"));
    };
    let built = match build_embed(&route.endpoint(), &texts) {
        Ok(built) => built,
        Err(error) => {
            probe.release();
            seat.release();
            return Err(error);
        }
    };
    let bytes = tokio::time::timeout(profile.timeout, read_whole(client, route, &built, profile.retries, EMBED_BYTES)).await;
    let bytes = match bytes {
        Err(_) => {
            probe.failure();
            drop(seat);
            return Err(deadline());
        }
        Ok(Err(failure)) => return Err(failure.end(probe, seat)),
        Ok(Ok(bytes)) => bytes,
    };
    // Embedding answers do not always report usage, so the reservation is charged as it stands.
    let tokens = route.max_input;
    let cost = route.input_price.saturating_mul(route.max_input);
    match read_embed(route.kind, &bytes, texts.len()) {
        Ok(vectors) => {
            probe.success();
            seat.settle(tokens, cost);
            Ok(vectors)
        }
        Err(error) => {
            probe.failure();
            seat.settle(tokens, cost);
            Err(error)
        }
    }
}
