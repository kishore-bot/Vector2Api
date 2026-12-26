//! The answers as cells. Lists are plain, as the engine builds them: the Python side
//! reads them by position.

use v2_sdk::Val;

use crate::plan::Call;
use crate::provider::{Reply, Usage};

/// A whole answer: `[text, LIST of [id, name, arguments JSON TEXT], [input, output, cached], stop]`.
pub(crate) fn chat(reply: Reply) -> Val {
    let calls = reply.calls.into_iter().map(call).collect();
    Val::List(vec![Val::Text(reply.text), Val::List(calls), usage(reply.usage), Val::Text(reply.stop)])
}

fn call(call: Call) -> Val {
    Val::List(vec![Val::Text(call.id), Val::Text(call.name), Val::Text(call.arguments)])
}

fn usage(usage: Usage) -> Val {
    Val::List(vec![number(usage.input), number(usage.output), number(usage.cached)])
}

/// A count as a whole number. A count above the largest whole number is the largest.
pub(crate) fn number(value: impl TryInto<i64>) -> Val {
    Val::Int(value.try_into().unwrap_or(i64::MAX))
}

/// A piece of streamed text.
pub(crate) fn text(text: String) -> Val {
    Val::Text(text)
}

/// The vectors of an embedding call: one bytes value per text, each number as little-endian f32.
pub(crate) fn vectors(vectors: &[Vec<f32>]) -> Val {
    Val::List(
        vectors
            .iter()
            .map(|vector| {
                let mut bytes = Vec::with_capacity(vector.len() * 4);
                for number in vector {
                    bytes.extend_from_slice(&number.to_le_bytes());
                }
                Val::Bytes(bytes)
            })
            .collect(),
    )
}
