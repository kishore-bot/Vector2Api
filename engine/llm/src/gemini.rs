//! Gemini `generateContent` and `batchEmbedContents` (v1beta). Request shape from the
//! API reference of 2026: `contents` with `parts`, `generationConfig` with
//! `responseJsonSchema`, `functionDeclarations` with `parametersJsonSchema`.
//!
//! A function call may carry a `thoughtSignature` that must come back with it. The
//! call id is the only text that can hold it, so it is stored as `id US signature`
//! (US is the unit separator, U+001F). A call the provider gave no id for is marked
//! `noid-N`, and its id is not sent back.

use serde_json::{Value, json};
use v2_sdk::Error;

use crate::{Built, Event, Reply, Usage, auth, body, finite_vector, parse_answer, path_segment};
use crate::error::{refused, unavailable};
use crate::plan::{Call, Item, Plan, Role};
use crate::Endpoint;

const SEPARATOR: char = '\u{1f}';
const NO_ID: &str = "noid-";

pub fn chat(route: &Endpoint<'_>, plan: &Plan, max_output: u64, stream: bool) -> Result<Built, Error> {
    let model = path_segment(route.model);
    let verb = if stream { "streamGenerateContent?alt=sse" } else { "generateContent" };
    let mut config = json!({"maxOutputTokens": max_output, "candidateCount": 1});
    if let Some(temperature) = plan.temperature {
        config["temperature"] = json!(temperature);
    }
    // `MINIMAL` is the least; the newest models start at `LOW` and refuse it.
    if let Some(effort) = route.effort {
        let level = if effort == "none" { "MINIMAL".to_owned() } else { effort.to_ascii_uppercase() };
        config["thinkingConfig"] = json!({"thinkingLevel": level});
    }
    if let Some(text) = &plan.schema {
        config["responseMimeType"] = json!("application/json");
        config["responseJsonSchema"] = schema(text)?;
    }
    let mut request = json!({"contents": contents(plan)?, "generationConfig": config});
    let system: Vec<&str> = plan
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { role: Role::System, text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if !system.is_empty() {
        request["systemInstruction"] = json!({"parts": [{"text": system.join("\n")}]});
    }
    if !plan.tools.is_empty() {
        let declarations = plan
            .tools
            .iter()
            .map(|tool| Ok(json!({"name": tool.name, "description": tool.about, "parametersJsonSchema": schema(&tool.schema)?})))
            .collect::<Result<Vec<_>, Error>>()?;
        request["tools"] = json!([{"functionDeclarations": declarations}]);
    }
    Ok(Built {
        path: format!("/models/{model}:{verb}"),
        body: body(&request)?,
        auth: auth(route, "x-goog-api-key", str::to_owned)?,
    })
}

fn schema(text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|_| refused("E_VALIDATION", "a schema must be JSON Schema text"))
}

/// The Gemini contents: `user` and `model` turns, with consecutive turns of one role merged.
fn contents(plan: &Plan) -> Result<Vec<Value>, Error> {
    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    let mut push = |role: &'static str, part: Value| match turns.last_mut() {
        Some((last, parts)) if *last == role => parts.push(part),
        _ => turns.push((role, vec![part])),
    };
    for item in &plan.items {
        match item {
            Item::Text { role: Role::System, .. } => {}
            Item::Text { role, text, .. } => {
                let role = if *role == Role::Assistant { "model" } else { "user" };
                push(role, json!({"text": text}));
            }
            Item::Calls(calls) => {
                for call in calls {
                    push("model", function_call(call)?);
                }
            }
            Item::Results(results) => {
                for answer in results {
                    let (id, _) = split_id(&answer.id);
                    let mut response = json!({"name": answer.name, "response": {"result": answer.text}});
                    if !id.starts_with(NO_ID) {
                        response["id"] = json!(id);
                    }
                    push("user", json!({"functionResponse": response}));
                }
            }
        }
    }
    if turns.is_empty() {
        return Err(refused("E_VALIDATION", "give at least one message that is not a system message"));
    }
    Ok(turns.into_iter().map(|(role, parts)| json!({"role": role, "parts": parts})).collect())
}

/// One replayed call as a part, with its signature when it has one.
fn function_call(call: &Call) -> Result<Value, Error> {
    let (id, signature) = split_id(&call.id);
    let args = schema(&call.arguments)?;
    let mut function = json!({"name": call.name, "args": args});
    if !id.starts_with(NO_ID) {
        function["id"] = json!(id);
    }
    let mut part = json!({"functionCall": function});
    if let Some(signature) = signature {
        part["thoughtSignature"] = json!(signature);
    }
    Ok(part)
}

/// Splits a stored id into the provider's id and its signature.
fn split_id(stored: &str) -> (&str, Option<&str>) {
    match stored.split_once(SEPARATOR) {
        Some((id, signature)) => (id, Some(signature)),
        None => (stored, None),
    }
}

/// The stored id of a call the provider sent: its id (or a marked one), and its signature.
fn stored_id(provider_id: Option<&str>, index: usize, signature: Option<&str>) -> String {
    let id = match provider_id {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => format!("{NO_ID}{index}"),
    };
    match signature {
        Some(signature) => format!("{id}{SEPARATOR}{signature}"),
        None => id,
    }
}

/// Reads a whole answer: the text (thoughts left out), the calls, usage and finish reason.
pub fn read(bytes: &[u8]) -> Result<Reply, Error> {
    let value = parse_answer(bytes)?;
    let candidate = value.pointer("/candidates/0").ok_or_else(unavailable)?;
    let mut text = String::new();
    let mut calls = Vec::new();
    collect(candidate, &mut text, &mut calls, &mut 0)?;
    let usage = usage(value.get("usageMetadata"));
    let stop = candidate.get("finishReason").and_then(Value::as_str).unwrap_or("unknown").to_owned();
    Ok(Reply { text, calls, usage, stop })
}

/// The text parts and the function-call parts of one candidate, in order.
fn collect(candidate: &Value, text: &mut String, calls: &mut Vec<Call>, index: &mut usize) -> Result<(), Error> {
    for part in candidate.pointer("/content/parts").and_then(Value::as_array).into_iter().flatten() {
        if let Some(piece) = part.get("text").and_then(Value::as_str)
            && !part.get("thought").and_then(Value::as_bool).unwrap_or(false)
        {
            text.push_str(piece);
        }
        if let Some(function) = part.get("functionCall") {
            let name = function.get("name").and_then(Value::as_str).ok_or_else(unavailable)?;
            let provider_id = function.get("id").and_then(Value::as_str);
            let signature = part.get("thoughtSignature").and_then(Value::as_str);
            let args = function.get("args").map_or_else(|| "{}".to_owned(), Value::to_string);
            calls.push(Call { id: stored_id(provider_id, *index, signature), name: name.to_owned(), arguments: args });
            *index += 1;
        }
    }
    Ok(())
}

fn usage(value: Option<&Value>) -> Usage {
    let Some(value) = value else { return Usage::default() };
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let thoughts = number("thoughtsTokenCount");
    Usage {
        input: number("promptTokenCount"),
        output: number("candidatesTokenCount") + thoughts,
        cached: number("cachedContentTokenCount"),
        written: 0,
    }
}

/// One stream event (a `GenerateContentResponse`). Returns `true` once a finish reason has come.
pub fn event(value: &Value, out: &mut Vec<Event>) -> Result<bool, Error> {
    if value.get("error").is_some() {
        return Err(unavailable());
    }
    let Some(candidate) = value.pointer("/candidates/0") else {
        if let Some(meta) = value.get("usageMetadata") {
            out.push(Event::Usage(usage(Some(meta))));
        }
        return Ok(false);
    };
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut index = 0;
    collect(candidate, &mut text, &mut calls, &mut index)?;
    if !text.is_empty() {
        out.push(Event::Text(text));
    }
    out.extend(calls.into_iter().map(Event::Call));
    if let Some(meta) = value.get("usageMetadata") {
        out.push(Event::Usage(usage(Some(meta))));
    }
    match candidate.get("finishReason").and_then(Value::as_str) {
        Some(reason) => {
            out.push(Event::Stop(reason.to_owned()));
            Ok(true)
        }
        None => Ok(false),
    }
}

/// The embedding request for a batch of texts, in order.
pub fn embed(route: &Endpoint<'_>, texts: &[String]) -> Result<Built, Error> {
    let resource = format!("models/{}", path_segment(route.model));
    let requests: Vec<Value> = texts
        .iter()
        .map(|text| json!({"model": resource, "content": {"parts": [{"text": text}]}}))
        .collect();
    Ok(Built {
        path: format!("/{resource}:batchEmbedContents"),
        body: body(&json!({"requests": requests}))?,
        auth: auth(route, "x-goog-api-key", str::to_owned)?,
    })
}

/// The vectors of a batch answer, in order. Each vector must be finite.
pub fn read_embed(bytes: &[u8], count: usize) -> Result<Vec<Vec<f32>>, Error> {
    let value = parse_answer(bytes)?;
    let items = value.get("embeddings").and_then(Value::as_array).ok_or_else(unavailable)?;
    if items.len() != count {
        return Err(unavailable());
    }
    items
        .iter()
        .map(|item| finite_vector(item.get("values").and_then(Value::as_array).ok_or_else(unavailable)?))
        .collect()
}
