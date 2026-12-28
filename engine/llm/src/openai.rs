//! OpenAI Chat Completions and Embeddings, and any server that speaks them (a
//! `base_url`). Request shape from the API reference of 2026: `max_completion_tokens`,
//! `tools` of type `function`, `response_format` with a `json_schema`.

use serde_json::{Value, json};
use v2_sdk::Error;

use crate::{Built, Event, Reply, Usage, auth, body, finite_vector, parse_answer};
use crate::error::{refused, unavailable};
use crate::plan::{Item, Plan, Role};
use crate::Endpoint;
use crate::stream::Partial;

pub fn chat(route: &Endpoint<'_>, plan: &Plan, max_output: u64, stream: bool) -> Result<Built, Error> {
    let mut request = json!({
        "model": route.model,
        "messages": messages(plan),
        "stream": stream,
    });
    let limit = if route.plain { "max_tokens" } else { "max_completion_tokens" };
    request[limit] = json!(max_output);
    if let Some(effort) = route.effort.filter(|_| route.plain) {
        request["reasoning_effort"] = json!(effort);
    }
    if stream && !route.plain {
        request["stream_options"] = json!({"include_usage": true});
    }
    if let Some(temperature) = plan.temperature {
        request["temperature"] = json!(temperature);
    }
    if !plan.tools.is_empty() {
        request["tools"] = plan
            .tools
            .iter()
            .map(|tool| {
                Ok(json!({"type": "function", "function": {
                    "name": tool.name,
                    "description": tool.about,
                    "parameters": schema(&tool.schema)?,
                }}))
            })
            .collect::<Result<Vec<_>, Error>>()?
            .into();
    }
    if let Some(text) = plan.schema.as_ref().filter(|_| !route.plain) {
        request["response_format"] = json!({"type": "json_schema", "json_schema": {
            "name": "answer",
            "schema": schema(text)?,
            "strict": true,
        }});
    }
    Ok(Built {
        path: "/chat/completions".to_owned(),
        body: body(&request)?,
        auth: auth(route, "authorization", |key| format!("Bearer {key}"))?,
    })
}

fn schema(text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|_| refused("E_VALIDATION", "a schema must be JSON Schema text"))
}

/// The OpenAI messages of the plan. Replayed calls are one assistant turn, together with the text that the
/// assistant said before them, and each result is one `tool` message.
fn messages(plan: &Plan) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in &plan.items {
        match item {
            Item::Text { role, text, .. } => out.push(json!({"role": role_name(*role), "content": text})),
            Item::Calls(calls) => {
                let calls: Vec<Value> = calls
                    .iter()
                    .map(|call| json!({
                        "id": call.id,
                        "type": "function",
                        "function": {"name": call.name, "arguments": call.arguments},
                    }))
                    .collect();
                match out.last_mut() {
                    Some(said) if said["role"] == "assistant" && said.get("tool_calls").is_none() => {
                        said["tool_calls"] = Value::Array(calls);
                    }
                    _ => out.push(json!({"role": "assistant", "content": null, "tool_calls": calls})),
                }
            }
            Item::Results(results) => {
                for answer in results {
                    out.push(json!({"role": "tool", "tool_call_id": answer.id, "content": answer.text}));
                }
            }
        }
    }
    out
}

const fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

/// Reads a whole chat answer: the text, the proposed calls, the usage and the finish reason.
pub fn read(bytes: &[u8]) -> Result<Reply, Error> {
    let value = parse_answer(bytes)?;
    let choice = value.pointer("/choices/0").ok_or_else(unavailable)?;
    let message = choice.get("message").ok_or_else(unavailable)?;
    let text = message.get("content").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut calls = Vec::new();
    for item in message.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
        let function = item.get("function").ok_or_else(unavailable)?;
        calls.push(crate::plan::Call {
            id: item.get("id").and_then(Value::as_str).ok_or_else(unavailable)?.to_owned(),
            name: function.get("name").and_then(Value::as_str).ok_or_else(unavailable)?.to_owned(),
            arguments: function.get("arguments").and_then(Value::as_str).ok_or_else(unavailable)?.to_owned(),
        });
    }
    let stop = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("unknown").to_owned();
    Ok(Reply { text, calls, usage: usage(value.get("usage")), stop })
}

fn usage(value: Option<&Value>) -> Usage {
    let Some(value) = value else { return Usage::default() };
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cached = value.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0);
    Usage { input: number("prompt_tokens"), output: number("completion_tokens"), cached, written: 0 }
}

/// One stream event: a JSON chunk, or the end marker. Returns `true` at the end marker.
pub fn event(state: &mut Partial, value: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
    if value.get("error").is_some() {
        return Err(unavailable());
    }
    if let Some(usage_value) = value.get("usage").filter(|usage| !usage.is_null()) {
        out.push(Event::Usage(usage(Some(usage_value))));
    }
    for choice in value.get("choices").and_then(Value::as_array).into_iter().flatten() {
        if let Some(delta) = choice.get("delta") {
            if let Some(text) = delta.get("content").and_then(Value::as_str).filter(|text| !text.is_empty()) {
                out.push(Event::Text(text.to_owned()));
            }
            for part in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                state.open_call(part.get("index").and_then(Value::as_u64).unwrap_or(0), part)?;
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            state.finish(out);
            out.push(Event::Stop(reason.to_owned()));
        }
    }
    Ok(())
}

/// The embedding request: the texts, in order.
pub fn embed(route: &Endpoint<'_>, texts: &[String]) -> Result<Built, Error> {
    let request = json!({"model": route.model, "input": texts, "encoding_format": "float"});
    Ok(Built {
        path: "/embeddings".to_owned(),
        body: body(&request)?,
        auth: auth(route, "authorization", |key| format!("Bearer {key}"))?,
    })
}

/// The vectors of an embedding answer, in input order. Each must be finite.
pub fn read_embed(bytes: &[u8], count: usize) -> Result<Vec<Vec<f32>>, Error> {
    let value = parse_answer(bytes)?;
    let data = value.get("data").and_then(Value::as_array).ok_or_else(unavailable)?;
    let mut vectors: Vec<Option<Vec<f32>>> = vec![None; count];
    for item in data {
        let index = item.get("index").and_then(Value::as_u64).ok_or_else(unavailable)?;
        let slot = vectors.get_mut(usize::try_from(index).map_err(|_| unavailable())?).ok_or_else(unavailable)?;
        let numbers = item.get("embedding").and_then(Value::as_array).ok_or_else(unavailable)?;
        *slot = Some(finite_vector(numbers)?);
    }
    vectors.into_iter().collect::<Option<Vec<_>>>().ok_or_else(unavailable)
}
