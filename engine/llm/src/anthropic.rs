//! Anthropic Messages. Request shape from the Messages reference of 2026: `max_tokens`
//! is required, `system` is a string, `tools` take `input_schema`, and a stream has
//! `message_start`, `content_block_*`, `message_delta` and `message_stop` events.
//! The `anthropic-version` header is `2023-06-01`, as in 1.0.0; it is not on the
//! fetched page, so it is checked against the live API before a release.

use serde_json::{Value, json};
use v2_sdk::Error;

use crate::stream::Partial;
use crate::{Built, Event, Reply, Usage, auth, body, parse_answer};
use crate::error::{refused, unavailable};
use crate::plan::{Call, Item, Plan, Role};
use crate::Endpoint;

pub fn chat(route: &Endpoint<'_>, plan: &Plan, max_output: u64, stream: bool) -> Result<Built, Error> {
    if plan.schema.is_some() {
        return Err(refused("E_VALIDATION", "typed answers need provider openai or gemini; anthropic does not take a schema here"));
    }
    let mut request = json!({
        "model": route.model,
        "max_tokens": max_output,
        "messages": messages(plan)?,
        "stream": stream,
    });
    let system: Vec<(&str, bool)> = plan
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { role: Role::System, text, cache } => Some((text.as_str(), *cache)),
            _ => None,
        })
        .collect();
    if system.iter().any(|(_, cache)| *cache) {
        // Blocks, because only a block can carry the mark of the cache.
        request["system"] = system.iter().map(|(text, cache)| text_block(text, *cache)).collect();
    } else if !system.is_empty() {
        let texts: Vec<&str> = system.iter().map(|(text, _)| *text).collect();
        request["system"] = json!(texts.join("\n"));
    }
    if let Some(temperature) = plan.temperature {
        request["temperature"] = json!(temperature);
    }
    if !plan.tools.is_empty() {
        request["tools"] = plan
            .tools
            .iter()
            .map(|tool| Ok(json!({"name": tool.name, "description": tool.about, "input_schema": schema(&tool.schema)?})))
            .collect::<Result<Vec<_>, Error>>()?
            .into();
    }
    let mut headers = auth(route, "x-api-key", str::to_owned)?;
    headers.push(("anthropic-version", "2023-06-01".to_owned()));
    Ok(Built { path: "/messages".to_owned(), body: body(&request)?, auth: headers })
}

fn schema(text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|_| refused("E_VALIDATION", "a schema must be JSON Schema text"))
}

/// `cache`: the provider keeps everything up to this block for the next request.
fn text_block(text: &str, cache: bool) -> Value {
    let mut block = json!({"type": "text", "text": text});
    if cache {
        block["cache_control"] = json!({"type": "ephemeral"});
    }
    block
}

/// The Anthropic messages. Consecutive turns of one role are merged, as the API asks.
/// Every block is a typed block: text, tool_use or tool_result.
fn messages(plan: &Plan) -> Result<Vec<Value>, Error> {
    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    let mut push = |role: &'static str, block: Value| match turns.last_mut() {
        Some((last, blocks)) if *last == role => blocks.push(block),
        _ => turns.push((role, vec![block])),
    };
    for item in &plan.items {
        match item {
            Item::Text { role: Role::System, .. } => {}
            Item::Text { role, text, cache } => {
                let role = if *role == Role::Assistant { "assistant" } else { "user" };
                push(role, text_block(text, *cache));
            }
            Item::Calls(calls) => {
                for call in calls {
                    let input = schema(&call.arguments)?;
                    push("assistant", json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input}));
                }
            }
            Item::Results(results) => {
                for answer in results {
                    push("user", json!({"type": "tool_result", "tool_use_id": answer.id, "content": answer.text}));
                }
            }
        }
    }
    if turns.is_empty() {
        return Err(refused("E_VALIDATION", "give at least one message that is not a system message"));
    }
    Ok(turns.into_iter().map(|(role, content)| json!({"role": role, "content": content})).collect())
}

/// Reads a whole answer: its text blocks, its tool_use blocks, usage and stop reason.
pub fn read(bytes: &[u8]) -> Result<Reply, Error> {
    let value = parse_answer(bytes)?;
    let mut text = String::new();
    let mut calls = Vec::new();
    for block in value.get("content").and_then(Value::as_array).ok_or_else(unavailable)? {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
            Some("tool_use") => calls.push(Call {
                id: block.get("id").and_then(Value::as_str).ok_or_else(unavailable)?.to_owned(),
                name: block.get("name").and_then(Value::as_str).ok_or_else(unavailable)?.to_owned(),
                arguments: block.get("input").map_or_else(|| "{}".to_owned(), Value::to_string),
            }),
            _ => {}
        }
    }
    let stop = value.get("stop_reason").and_then(Value::as_str).unwrap_or("unknown").to_owned();
    let usage = value.get("usage").map(|usage| counts(usage, 0)).unwrap_or_default();
    Ok(Reply { text, calls, usage, stop })
}

/// The counts of one usage object. `input` is the sum of the fresh, cached and written tokens, as in 1.0.0.
fn counts(usage: &Value, output_so_far: u64) -> Usage {
    let number = |key: &str| usage.get(key).and_then(Value::as_u64);
    let cached = number("cache_read_input_tokens").unwrap_or(0);
    let written = number("cache_creation_input_tokens").unwrap_or(0);
    let fresh = number("input_tokens").unwrap_or(0);
    Usage {
        input: fresh + cached + written,
        output: number("output_tokens").unwrap_or(output_so_far),
        cached,
        written,
    }
}

/// One stream event. Returns `true` at `message_stop`.
pub fn event(state: &mut Partial, value: &Value, out: &mut Vec<Event>) -> Result<bool, Error> {
    match value.get("type").and_then(Value::as_str) {
        Some("message_start") => {
            if let Some(usage) = value.pointer("/message/usage") {
                state.usage = counts(usage, 0);
            }
        }
        Some("content_block_start") => {
            let block = value.get("content_block").ok_or_else(unavailable)?;
            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                let index = value.get("index").and_then(Value::as_u64).ok_or_else(unavailable)?;
                let id = block.get("id").and_then(Value::as_str).ok_or_else(unavailable)?;
                let name = block.get("name").and_then(Value::as_str).ok_or_else(unavailable)?;
                state.start(index, id, name)?;
            }
        }
        Some("content_block_delta") => {
            let delta = value.get("delta").ok_or_else(unavailable)?;
            match delta.get("type").and_then(Value::as_str) {
                Some("text_delta") => {
                    let text = delta.get("text").and_then(Value::as_str).ok_or_else(unavailable)?;
                    if !text.is_empty() {
                        out.push(Event::Text(text.to_owned()));
                    }
                }
                Some("input_json_delta") => {
                    let index = value.get("index").and_then(Value::as_u64).ok_or_else(unavailable)?;
                    let piece = delta.get("partial_json").and_then(Value::as_str).unwrap_or("");
                    state.add(index, piece)?;
                }
                _ => {}
            }
        }
        Some("message_delta") => {
            if let Some(output) = value.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                state.usage.output = output;
            }
            if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                out.push(Event::Stop(reason.to_owned()));
            }
        }
        Some("message_stop") => {
            out.push(Event::Usage(state.usage));
            state.finish(out);
            return Ok(true);
        }
        Some("error") => return Err(unavailable()),
        _ => {}
    }
    Ok(false)
}
