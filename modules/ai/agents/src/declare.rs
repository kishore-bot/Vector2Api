//! The agents of the app, made once before the port is open: each `@agent` mark,
//! checked against the routes of the app. Every mistake is said together.

use v2_sdk::Val;

use crate::fit::Input;
use crate::memory;
use crate::python::{self, Sandbox};
use crate::tool::{Target, Tool, model_name};

/// The limits of the gateway for one tool.
const MOST_ABOUT: usize = 1024;
const MOST_SCHEMA: usize = 16_384;
const MOST_TOOLS: usize = 32;
const QUESTION: &str = r#"{"type":"object","properties":{"question":{"type":"string"}},"required":["question"]}"#;

#[derive(Debug)]
pub(crate) struct Agent {
    /// `Class.method`
    pub(crate) name: String,
    pub(crate) instruct: String,
    pub(crate) profile: String,
    pub(crate) tools: Vec<Tool>,
    pub(crate) max_rounds: i64,
    pub(crate) seconds: i64,
    pub(crate) max_tokens: i64,
    pub(crate) max_output: i64,
    /// How many of the newest notes of the user a run is given; 0 is no memory.
    pub(crate) memory: i64,
    /// The notes closest to the question, not only the newest.
    pub(crate) by_meaning: bool,
    /// What one call of its model takes; set at the start. None: not known.
    pub(crate) input: Option<Input>,
}

/// What a declaration says, before its tools are looked up.
#[derive(Debug, Default)]
pub(crate) struct Declared {
    pub(crate) name: String,
    pub(crate) instruct: String,
    pub(crate) profile: String,
    pub(crate) tools: Vec<String>,
    /// Tools that wait for a yes although they only read.
    pub(crate) ask: Vec<String>,
    /// Commands that run without a yes.
    pub(crate) auto: Vec<String>,
    pub(crate) max_rounds: i64,
    pub(crate) seconds: i64,
    pub(crate) max_tokens: i64,
    pub(crate) max_output: i64,
    pub(crate) memory: i64,
    /// "newest" or "meaning"; "" is "newest".
    pub(crate) memory_by: String,
}

/// One route as `engine.routes/1` gives it.
#[derive(Debug)]
pub(crate) struct Route {
    pub(crate) number: i64,
    pub(crate) name: String,
    pub(crate) read: bool,
    pub(crate) stream: bool,
    pub(crate) allow: Option<String>,
    pub(crate) about: String,
    pub(crate) input: String,
}

fn text(value: &Val) -> Option<String> {
    match value {
        Val::Text(text) => Some(text.clone()),
        _ => None,
    }
}

fn texts(value: &Val) -> Option<Vec<String>> {
    match value {
        Val::List(items) => items.iter().map(text).collect(),
        _ => None,
    }
}

fn number(value: &Val) -> Option<i64> {
    match value {
        Val::Int(number) => Some(*number),
        _ => None,
    }
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output]`.
pub(crate) fn routes(answer: &Val) -> Option<Vec<Route>> {
    let Val::List(items) = answer else { return None };
    let route = |item: &Val| {
        let Val::List(f) = item else { return None };
        let [n, name, _, _, Val::Bool(read), Val::Bool(stream), _, allow, about, input, _] = f.as_slice() else {
            return None;
        };
        Some(Route {
            number: number(n)?,
            name: text(name)?,
            read: *read,
            stream: *stream,
            allow: text(allow),
            about: text(about)?,
            input: text(input)?,
        })
    };
    items.iter().map(route).collect()
}

/// `[number, name, options, schema, about, needs caller]` of `engine.works/1`; an option is
/// `[name, value]`.
pub(crate) fn declared(answer: &Val) -> Option<Vec<Declared>> {
    let Val::List(items) = answer else { return None };
    let one = |item: &Val| {
        let Val::List(fields) = item else { return None };
        let [_, _, Val::List(options), ..] = fields.as_slice() else { return None };
        let mut made = Declared::default();
        for option in options {
            let Val::List(pair) = option else { return None };
            let [Val::Text(key), value] = pair.as_slice() else { return None };
            match key.as_str() {
                "name" => made.name = text(value)?,
                "instruct" => made.instruct = text(value)?,
                "profile" => made.profile = text(value)?,
                "tools" => made.tools = texts(value)?,
                "ask" => made.ask = texts(value)?,
                "auto" => made.auto = texts(value)?,
                "max_rounds" => made.max_rounds = number(value)?,
                "seconds" => made.seconds = number(value)?,
                "max_tokens" => made.max_tokens = number(value)?,
                "max_output" => made.max_output = number(value)?,
                "memory" => made.memory = number(value)?,
                "memory_by" => made.memory_by = text(value)?,
                _ => return None,
            }
        }
        Some(made)
    };
    items.iter().map(one).collect()
}

/// What the app has, for the checks.
pub(crate) struct Has<'a> {
    pub(crate) routes: &'a [Route],
    pub(crate) rag: bool,
    pub(crate) database: bool,
    /// `[limits] request_deadline`: a run is part of a request.
    pub(crate) deadline_ms: i64,
    /// The named tools of other MCP servers that `[mcp_client]` allows.
    pub(crate) remote: &'a [Allowed],
    pub(crate) sandbox: &'a Sandbox,
}

/// One `mcp:server.tool` as `mcp_client.allowed/1` answers it.
#[derive(Debug)]
pub(crate) struct Allowed {
    /// As the declaration writes it.
    pub(crate) name: String,
    pub(crate) writes: bool,
    pub(crate) permission: String,
}

/// The agents, or every mistake, each with what to change.
pub(crate) fn agents(all: Vec<Declared>, has: &Has<'_>) -> Result<Vec<Agent>, String> {
    let mut wrong = Vec::new();
    let mut made: Vec<Agent> = Vec::new();
    let names: Vec<String> = all.iter().map(|one| one.name.clone()).collect();
    for (at, one) in all.into_iter().enumerate() {
        let name = one.name.clone();
        if names[..at].contains(&name) {
            wrong.push(format!("two agents have the name {name}; rename one method."));
        }
        let limits = [
            ("max_rounds", one.max_rounds, 1, 16),
            ("seconds", one.seconds, 1, 600),
            ("max_tokens", one.max_tokens, 1000, 10_000_000),
            ("max_output", one.max_output, 1, 32_000),
        ];
        for (key, value, least, most) in limits {
            if !(least..=most).contains(&value) {
                wrong.push(format!("{name}: {key} must be from {least} to {most}."));
            }
        }
        if !(0..=memory::MOST_RECALL).contains(&one.memory) {
            wrong.push(format!("{name}: Memory(recall=) must be from 1 to {}.", memory::MOST_RECALL));
        }
        if !["", "newest", "meaning"].contains(&one.memory_by.as_str()) {
            wrong.push(format!("{name}: Memory(by=) is \"newest\" or \"meaning\"."));
        }
        if one.memory > 0 && !has.database {
            wrong.push(format!("{name} has memory, which needs a database. Add [db] and the database module."));
        }
        if one.seconds.saturating_mul(1000) > has.deadline_ms {
            wrong.push(format!(
                "{name}: seconds = {} is over [limits] request_deadline ({} ms), so the request ends first. Lower \
                 seconds or raise request_deadline.",
                one.seconds, has.deadline_ms
            ));
        }
        if one.instruct.trim().is_empty() || one.instruct.len() > 16_384 {
            wrong.push(format!("{name}: instruct is the task of the model, 1 to 16384 bytes."));
        }
        if one.tools.len() > MOST_TOOLS {
            wrong.push(format!("{name}: an agent has at most {MOST_TOOLS} tools."));
        }
        for listed in one.ask.iter().chain(&one.auto) {
            if !one.tools.contains(listed) {
                wrong.push(format!("{name}: ask and auto name {listed}, which is not in tools."));
            }
        }
        let mut tools: Vec<Tool> = Vec::new();
        for wanted in &one.tools {
            if names.contains(wanted) {
                wrong.push(format!("{name}: {wanted} is an agent, which cannot be a tool. Remove it."));
                continue;
            }
            match tool(wanted, &one, has) {
                Ok(tool) if tools.iter().any(|other| other.model_name == tool.model_name) => {
                    wrong.push(format!("{name}: {wanted} is named twice, or reads like another tool."));
                }
                Ok(tool) => tools.push(tool),
                Err(why) => wrong.push(format!("{name}: {why}")),
            }
        }
        if !has.database && (one.seconds > 60 || tools.iter().any(|tool| tool.ask)) {
            wrong.push(format!(
                "{name} waits for approvals or runs longer than 60 seconds, which needs a database. Add [db] and \
                 the database module, or set seconds to 60 or less and name every command in auto."
            ));
        }
        made.push(Agent {
            name,
            instruct: one.instruct,
            profile: one.profile,
            tools,
            max_rounds: one.max_rounds,
            seconds: one.seconds,
            max_tokens: one.max_tokens,
            max_output: one.max_output,
            memory: one.memory,
            by_meaning: one.memory > 0 && one.memory_by == "meaning",
            input: None,
        });
    }
    if wrong.is_empty() { Ok(made) } else { Err(wrong.join(" ")) }
}

fn tool(wanted: &str, one: &Declared, has: &Has<'_>) -> Result<Tool, String> {
    let model = model_name(wanted);
    if model.len() > 64 {
        return Err(format!("the name of the tool {wanted} is longer than 64 characters."));
    }
    let asks = one.ask.iter().any(|name| name == wanted);
    let auto = one.auto.iter().any(|name| name == wanted);
    if asks && auto {
        return Err(format!("{wanted} is in ask and in auto. Keep one."));
    }
    if wanted == memory::TOOL {
        if one.memory == 0 {
            return Err(format!("{wanted} needs memory=Memory() in @agent."));
        }
        return Ok(memory::tool(asks, auto));
    }
    if wanted == python::TOOL {
        return python::tool(has.sandbox, auto);
    }
    if let Some(source) = wanted.strip_prefix("rag:") {
        if !has.rag {
            return Err(format!("{wanted} needs the module rag. Add it to [modules] use."));
        }
        return Ok(Tool {
            name: wanted.to_owned(),
            model_name: model,
            target: Target::Source(source.to_owned()),
            writes: false,
            ask: asks,
            allow: None,
            about: format!("Searches the documents of the source {source}."),
            schema: QUESTION.to_owned(),
        });
    }
    if let Some(named) = wanted.strip_prefix("mcp:") {
        let found = has.remote.iter().find(|one| one.name == wanted);
        let (Some(allowed), Some((server, tool))) = (found, named.split_once('.')) else {
            return Err(format!(
                "{wanted} is no tool that [mcp_client] allows. Write mcp:server.tool and name the tool in \
                 tools or writes of [mcp_client.server]."
            ));
        };
        return Ok(Tool {
            name: wanted.to_owned(),
            model_name: model,
            target: Target::Remote { server: server.to_owned(), tool: tool.to_owned() },
            writes: allowed.writes,
            ask: asks || (allowed.writes && !auto),
            allow: Some(allowed.permission.clone()),
            // Read at each run from the server, with its agreed digest.
            about: String::new(),
            schema: String::new(),
        });
    }
    if has.routes.iter().filter(|route| route.name == wanted).count() > 1 {
        return Err(format!("the app has two routes {wanted}. Rename one class, so a tool is one route."));
    }
    let Some(route) = has.routes.iter().find(|route| route.name == wanted) else {
        return Err(format!("the app has no route {wanted}. Write Class.method of a route, or rag:source."));
    };
    if route.stream {
        return Err(format!("{wanted} is a stream, which cannot be a tool."));
    }
    if route.input.len() > MOST_SCHEMA {
        return Err(format!("the parameters of {wanted} are too large for a tool (16 KiB of JSON Schema)."));
    }
    Ok(Tool {
        name: wanted.to_owned(),
        model_name: model,
        target: Target::Route(route.number),
        writes: !route.read,
        ask: asks || (!route.read && !auto),
        allow: route.allow.clone(),
        about: route.about[..route.about.floor_char_boundary(MOST_ABOUT)].to_owned(),
        schema: route.input.clone(),
    })
}
