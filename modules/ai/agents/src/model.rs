//! One call of the model over `ai.chat/1`, and what it answered.

use std::borrow::Cow;

use v2_sdk::{Error, Val};

use crate::declare::Agent;
use crate::errors::odd;
use crate::fit;
use crate::memo::{Answered, Body, Proposed};
use crate::memory;
use crate::quote::RULE;
use crate::tool::Tool;

/// The most calls taken from one answer.
const MOST_CALLS: usize = 8;

/// The arguments of `ai.chat/1` after the asker.
pub(crate) struct Request {
    pub(crate) profile: String,
    pub(crate) messages: Val,
    pub(crate) options: Val,
    /// An upper bound of the input tokens: no token is shorter than a byte.
    pub(crate) input_bound: i64,
    /// The tools whose results are sent shorter than they are stored.
    pub(crate) cut: Vec<String>,
}

pub(crate) struct Said {
    pub(crate) text: String,
    pub(crate) calls: Vec<Proposed>,
    pub(crate) input: i64,
    pub(crate) output: i64,
}

fn size(value: &Val) -> usize {
    match value {
        Val::Text(text) => text.len() + 8,
        Val::Bytes(bytes) => bytes.len() + 8,
        Val::List(items) => items.iter().map(size).sum(),
        _ => 8,
    }
}

fn pair(name: &str, value: Val) -> Val {
    Val::list([Val::from(name), value])
}

fn three(a: &str, b: &str, c: &str) -> Val {
    Val::list([Val::from(a), Val::from(b), Val::from(c)])
}

/// `notes` is the message of the memory, of an agent that has one.
pub(crate) fn request(agent: &Agent, offered: &[&Tool], body: &Body, notes: Option<&str>) -> Request {
    let remembers = if agent.memory > 0 { memory::RULE } else { "" };
    let system = format!("{}{RULE}{remembers}", agent.instruct);
    let message = |role: &str, text: &str| Val::list([Val::from(role), Val::from(text), Val::Bool(false)]);
    let mut messages = vec![message("system", &system)];
    // Data in a message of its own, never part of the instruction.
    messages.extend(notes.map(|notes| message("user", notes)));
    messages.push(message("user", &body.question));
    let mut options = vec![pair("max_output", Val::Int(agent.max_output))];
    if !offered.is_empty() {
        let tools = offered.iter().map(|tool| three(&tool.model_name, &tool.about, &tool.schema));
        options.push(pair("tools", Val::list(tools)));
    }
    // "null" marks arguments that were refused; a provider takes an object only.
    let replayed = |call: &Proposed| if call.arguments == "null" { "{}" } else { call.arguments.as_str() }.to_owned();
    let stored: Vec<&Answered> = body.turns.iter().flat_map(|turn| &turn.results).collect();
    let texts: Vec<&str> = stored.iter().map(|one| one.text.as_str()).collect();
    let sent = match agent.input {
        Some(input) => {
            // As the gateway counts: every text, argument and description, and 16 each.
            let said = [Some(system.as_str()), notes, Some(body.question.as_str())];
            let calls = body.turns.iter().flat_map(|turn| &turn.calls);
            let fixed = 32
                + said.into_iter().flatten().map(|text| text.len() + 16).sum::<usize>()
                + offered.iter().map(|tool| tool.about.len() + tool.schema.len() + 16).sum::<usize>()
                + calls.map(|call| replayed(call).len() + 16).sum::<usize>();
            fit::results(&texts, input.room().saturating_sub(fixed), input.redacts)
        }
        None => texts.iter().map(|text| Cow::Borrowed(*text)).collect(),
    };
    let mut cut = Vec::new();
    let mut sent = stored.iter().zip(&sent);
    for turn in &body.turns {
        let calls = turn.calls.iter().map(|call| three(&call.id, &call.name, &replayed(call)));
        messages.push(pair("calls", Val::list(calls)));
        let mut results = Vec::with_capacity(turn.results.len());
        for (one, text) in sent.by_ref().take(turn.results.len()) {
            if text.as_ref() != one.text {
                cut.push(one.name.clone());
            }
            results.push(three(&one.id, &one.name, text));
        }
        messages.push(pair("results", Val::list(results)));
    }
    let messages = Val::list(messages);
    let options = Val::list(options);
    let input_bound = i64::try_from(size(&messages) + size(&options)).unwrap_or(i64::MAX);
    Request { profile: agent.profile.clone(), messages, options, input_bound, cut }
}

fn text(value: &Val) -> Option<&str> {
    match value {
        Val::Text(text) => Some(text),
        _ => None,
    }
}

fn proposed(value: &Val) -> Option<Proposed> {
    let Val::List(fields) = value else { return None };
    let [id, name, arguments] = fields.as_slice() else { return None };
    let name = text(name)?;
    let mut cut = name.to_owned();
    cut.truncate(name.floor_char_boundary(64));
    Some(Proposed { id: text(id)?.to_owned(), name: cut, arguments: text(arguments)?.to_owned() })
}

/// `[text, calls, [input, output, cached], stop]`.
pub(crate) fn said(value: &Val) -> Result<Said, Error> {
    let wrong = || odd("ai.chat/1");
    let Val::List(fields) = value else { return Err(wrong()) };
    let [answer, Val::List(calls), Val::List(usage), _stop] = fields.as_slice() else { return Err(wrong()) };
    let [Val::Int(input), Val::Int(output), _] = usage.as_slice() else { return Err(wrong()) };
    let calls = calls.iter().take(MOST_CALLS).map(proposed).collect::<Option<Vec<_>>>();
    Ok(Said {
        text: text(answer).ok_or_else(wrong)?.to_owned(),
        calls: calls.ok_or_else(wrong)?,
        input: (*input).max(0),
        output: (*output).max(0),
    })
}
