//! Experimental AG-UI 1.0 HTTP/SSE for one explicitly exposed read-only route.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Map, Value, json};
use v2_sdk::{Args, Ask, Call, Error, Host, Module, Reply, Service, Settings, Val, Work, settings};

const PLACE: &str = "agui";
const MAX_ROUTES: usize = 32;
const MAX_BODY: usize = 64 * 1024;
const MAX_VALUE: usize = 8 * 1024;
const MAX_EVENT: usize = 16 * 1024;

#[derive(Default)]
pub struct Config {
    permission: String,
    routes: Vec<String>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

fn identifier(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self::default();
        for (key, value) in settings::pairs(PLACE, args)? {
            match key.as_str() {
                "folder" | "flavor" | "entries" => {}
                "permission" => config.permission = settings::text(PLACE, &key, value)?,
                "routes" => config.routes = settings::texts(PLACE, &key, value)?,
                _ => return Err(settings::unknown(PLACE, &key, &["permission", "routes"])),
            }
        }
        if config.routes.len() > MAX_ROUTES
            || config.routes.iter().enumerate().any(|(index, name)| {
                !identifier(name) || config.routes[..index].contains(name)
            })
        {
            return Err(invalid("[agui] routes must be at most 32 distinct route names"));
        }
        if !config.routes.is_empty() && !identifier(&config.permission) {
            return Err(invalid("[agui] needs a permission to expose routes"));
        }
        Ok(config)
    }
}

struct Target {
    number: i64,
    permission: Option<String>,
}

pub struct State {
    config: Config,
    routes: Ask,
    call: Ask,
    catalogue: OnceLock<BTreeMap<String, Target>>,
}

struct AgUi;

impl Module for AgUi {
    type Settings = Config;
    type Instance = Arc<State>;
    const NAME: &'static str = PLACE;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 64;
    const WAITING: usize = 128;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::now("agui.paths/1", paths),
        Service::later("agui.ready/1", ready),
        Service::later("agui.run/1", run),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let uses = host.uses();
        Ok(Arc::new(State { config, routes: uses.ask(0)?, call: uses.ask(1)?, catalogue: OnceLock::new() }))
    }
}

v2_sdk::export_module!(AgUi);

fn pair(name: &str, value: Val) -> Val {
    Val::list([Val::from(name), value])
}

fn paths(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    if state.config.routes.is_empty() {
        return Ok(Val::list([]).into());
    }
    let options = Val::list([
        pair("headers", Val::list([Val::from("content-type")])),
        pair("max_body", Val::Int(MAX_BODY as i64)),
        pair("rate", Val::from("60/minute")),
    ]);
    Ok(Val::list([Val::list([Val::from("POST"), Val::from("/agui"), Val::from("agui.run/1"), options])]).into())
}

fn catalog(names: &[String], routes: &Val) -> Result<BTreeMap<String, Target>, Error> {
    let Val::List(routes) = routes else { return Err(invalid("engine.routes/1 did not supply a route list")) };
    let mut found = BTreeMap::new();
    for name in names {
        let mut messages = routes.iter().filter_map(|row| match row {
            Val::List(cells) if matches!(cells.get(1), Some(Val::Text(found)) if found == name) => Some(cells.as_slice()),
            _ => None,
        });
        let Some([Val::Int(number), _, _, _, Val::Bool(true), Val::Bool(false), _, permission, _, _, _]) = messages.next() else {
            return Err(invalid(format!("[agui] {name} must be a read-only non-streaming route")));
        };
        if messages.next().is_some() {
            return Err(invalid(format!("[agui] {name} names more than one route")));
        }
        let permission = match permission {
            Val::Null => None,
            Val::Text(text) => Some(text.clone()),
            _ => return Err(invalid("engine.routes/1 supplied an invalid permission")),
        };
        found.insert(name.clone(), Target { number: *number, permission });
    }
    Ok(found)
}

fn ready(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        if !state.config.routes.is_empty() {
            let Reply::Value(routes) = state.routes.ask(Val::list([])).await? else {
                return Err(Error::failed("bad_answer", "engine.routes/1 did not return routes"));
            };
            let _ = state.catalogue.set(catalog(&state.config.routes, &routes)?);
        }
        Ok(Reply::Nothing)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    thread_id: String,
    run_id: String,
    #[serde(default)]
    protocol_version: Option<String>,
    messages: Vec<IgnoredAny>,
    #[serde(default)]
    tools: Vec<IgnoredAny>,
    #[serde(default)]
    context: Vec<IgnoredAny>,
    #[serde(default)]
    state: Map<String, Value>,
    forwarded_props: Invocation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    operation: String,
    arguments: Map<String, Value>,
}

impl Input {
    fn parse(body: &[u8]) -> Option<Self> {
        if body.len() > MAX_BODY {
            return None;
        }
        let input: Self = serde_json::from_slice(body).ok()?;
        let valid = input.messages.is_empty() && input.tools.is_empty() && input.context.is_empty() && input.state.is_empty()
            && input.protocol_version.as_deref().is_none_or(|version| version == "1.0")
            && [&input.thread_id, &input.run_id, &input.forwarded_props.operation].into_iter().all(|s| identifier(s));
        valid.then_some(input)
    }
}

fn response(status: i64, media: &str, bytes: Vec<u8>) -> Reply {
    let headers = Val::list([pair("content-type", Val::from(media)), pair("cache-control", Val::from("no-store"))]);
    Reply::Value(Val::list([Val::Int(status), headers, Val::from(bytes)]))
}

fn reject(status: i64, message: &str) -> Reply {
    response(status, "application/json", json!({"error": message}).to_string().into_bytes())
}

fn has(permissions: Args<'_>, name: &str) -> bool {
    (0..permissions.len()).any(|at| permissions.text(at) == Ok(name))
}

fn json_content(headers: Args<'_>) -> bool {
    let mut values = (0..headers.len()).filter_map(|at| {
        let pair = headers.list(at).ok()?;
        if pair.text(0).ok()? != "content-type" {
            return None;
        }
        pair.text(1).ok()
    });
    values.next().is_some_and(|value| value.split(';').next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")))
        && values.next().is_none()
}

fn frame(event: Value) -> Option<Vec<u8>> {
    let body = serde_json::to_vec(&event).ok()?;
    if body.len() > MAX_EVENT {
        return None;
    }
    let mut out = b"data: ".to_vec();
    out.extend(body);
    out.extend(b"\n\n");
    Some(out)
}

fn stream(input: &Input, arguments: &str, result: Option<&str>) -> Reply {
    let mut out = frame(json!({
        "type":"RUN_STARTED", "threadId":input.thread_id, "runId":input.run_id, "protocolVersion":"1.0"
    })).unwrap_or_default();
    if let Some(result) = result {
        let call = format!("{}:tool", input.run_id);
        let items = [
            json!({"type":"TOOL_CALL_START", "toolCallId":call, "toolCallName":input.forwarded_props.operation}),
            json!({"type":"TOOL_CALL_ARGS", "toolCallId":call, "delta":arguments}),
            json!({"type":"TOOL_CALL_END", "toolCallId":call}),
            json!({"type":"TOOL_CALL_RESULT", "toolCallId":call, "messageId":format!("{}:result", input.run_id), "content":result}),
            json!({"type":"RUN_FINISHED", "threadId":input.thread_id, "runId":input.run_id}),
        ];
        if let Some(complete) = items.into_iter().map(frame).collect::<Option<Vec<_>>>() {
            out.extend(complete.into_iter().flatten());
            return response(200, "text/event-stream", out);
        }
    }
    let error = frame(json!({"type":"RUN_ERROR", "code":"E_OPERATION", "message":"The read could not finish."}));
    out.extend(error.unwrap_or_default());
    response(200, "text/event-stream", out)
}

fn result(answer: Result<Reply, Error>) -> Option<String> {
    let Ok(Reply::Value(Val::List(values))) = answer else { return None };
    let Ok([Val::Int(200..=299), Val::Bytes(bytes)]) = <[Val; 2]>::try_from(values) else { return None };
    if bytes.is_empty() {
        return Some("null".into());
    }
    if bytes.len() > MAX_VALUE {
        return None;
    }
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    Some(parsed.to_string())
}

fn run(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let state = call.instance();
        let Some(catalogue) = state.catalogue.get() else { return Ok(reject(404, "No AG-UI routes configured.")) };
        let Ok(asker) = args.list(4) else { return Ok(reject(401, "Sign in.")) };
        let permissions = asker.list(3)?;
        if asker.text(1)?.is_empty() || asker.text(2)?.is_empty() || !has(permissions, &state.config.permission) {
            return Ok(reject(403, "AG-UI permission required."));
        }
        if !json_content(args.list(3)?) {
            return Ok(reject(415, "Use application/json."));
        }
        let Some(input) = Input::parse(args.bytes(5)?) else { return Ok(reject(400, "Invalid AG-UI run input.")) };
        let Some(target) = catalogue.get(&input.forwarded_props.operation).filter(|target| {
            target.permission.as_deref().is_none_or(|permission| has(permissions, permission))
        }) else { return Ok(reject(404, "Unknown AG-UI operation.")) };
        let arguments = serde_json::to_string(&input.forwarded_props.arguments)
            .map_err(|_| Error::failed("bad_args", "cannot write arguments"))?;
        if arguments.len() > MAX_VALUE {
            return Ok(reject(413, "AG-UI arguments are too large."));
        }
        let inner = Val::list([Val::Int(target.number), Val::Int(asker.int(0)?), Val::from(arguments.as_bytes().to_vec())]);
        // The engine checks the route permissions, guards, rate, types and tenant.
        let answer = result(state.call.ask(inner).await);
        Ok(stream(&input, &arguments, answer.as_deref()))
    })
}

#[cfg(test)]
mod tests;
