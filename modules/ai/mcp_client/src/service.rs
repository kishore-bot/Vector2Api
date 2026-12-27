//! The services for `agents`. The caller is checked here too: its tenant and the
//! permission of the server.

use std::sync::Arc;

use serde_json::Value;
use v2_sdk::{Args, Call, Error, Host, Level, Reply, Val, Work};

use crate::listing::Listed;
use crate::remote::{Failed, Remote};
use crate::settings::Config;

pub struct State {
    pub(crate) remotes: Vec<Arc<Remote>>,
    host: Host,
}

impl State {
    pub(crate) fn new(config: Config, host: &Host) -> Result<Self, Error> {
        let remotes = config.servers.into_iter().map(|server| {
            let name = server.name.clone();
            let made = Remote::new(server).map(Arc::new);
            made.map_err(|why| Error::failed("client", format!("[mcp_client.{name}] {why}")))
        });
        Ok(Self { remotes: remotes.collect::<Result<_, _>>()?, host: *host })
    }

    pub(crate) fn remote(&self, name: &str) -> Option<Arc<Remote>> {
        self.remotes.iter().find(|remote| remote.server.name == name).cloned()
    }
}

fn forbidden() -> Error {
    Error::refused("E_FORBIDDEN", "This caller may not use the tools of that MCP server.")
}

/// The server, when the caller cell `[handle, tenant, user, permissions, limited]`
/// may use it.
pub(crate) fn permitted(remote: &Remote, asker: &Args<'_>) -> Result<(), Error> {
    let permissions = asker.list(3)?;
    let holds = (0..permissions.len()).any(|at| permissions.text(at).is_ok_and(|one| one == remote.server.permission));
    let tenant = asker.text(1)?;
    let own = remote.server.tenant.as_deref().is_none_or(|wanted| wanted == tenant);
    if holds && own { Ok(()) } else { Err(forbidden()) }
}

/// The listed tool, when the settings name it and its digest is the agreed one.
/// One that its server says changes something is only usable from `writes`, where
/// it waits for a yes.
pub(crate) fn usable<'a>(remote: &Remote, listed: Option<&'a Listed>) -> Option<&'a Listed> {
    listed.filter(|tool| {
        remote.server.lists(&tool.name)
            && remote.server.agreed(&tool.name) == Some(&*tool.digest)
            && (!tool.says_writes || writes(remote, &tool.name))
    })
}

fn writes(remote: &Remote, tool: &str) -> bool {
    remote.server.writes.iter().any(|one| one == tool)
}

/// `mcp_client.allowed/1`: `[server, tool]` -> `[writes, permission]`, or NULL when
/// the settings do not name it. It asks no server.
pub(crate) fn allowed(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    let (server, tool) = (args.text(0)?, args.text(1)?);
    let found = state.remote(server).filter(|remote| remote.server.lists(tool));
    Ok(Reply::Value(match found {
        Some(remote) => Val::list([Val::Bool(writes(&remote, tool)), Val::from(remote.server.permission.as_str())]),
        None => Val::Null,
    }))
}

/// `mcp_client.describe/1`: `[asker, server, [tool...]]` -> `[[name, about, schema,
/// writes]]`. A tool that cannot be used now is left out, and the log says why.
pub(crate) fn describe(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let remote = state.remote(args.text(1)?).ok_or_else(forbidden)?;
        permitted(&remote, &args.list(0)?)?;
        let wanted = args.list(2)?;
        let wanted: Vec<String> =
            (0..wanted.len()).map(|at| wanted.text(at).map(str::to_owned)).collect::<Result<_, _>>()?;
        let server = remote.server.name.clone();
        let tools = match remote.tools().await {
            Ok(tools) => tools,
            Err(Failed { why, .. }) => {
                state.log(&format!("mcp_client: {server} cannot list its tools: {why}"));
                return Ok(Reply::Value(Val::list([])));
            }
        };
        let described = wanted.iter().filter_map(|name| {
            let Some(tool) = usable(&remote, tools.find(name)) else {
                let why = "it is gone, has no agreed digest, or says that it changes things but is not in writes";
                state.log(&format!("mcp_client: {server}.{name} is not used: {why}. See `vector2 mcp-tools`."));
                return None;
            };
            Some(Val::list([
                Val::from(tool.name.as_str()),
                Val::from(tool.about.as_str()),
                Val::from(tool.schema.as_str()),
                Val::Bool(writes(&remote, &tool.name)),
            ]))
        });
        Ok(Reply::Value(Val::list(described)))
    })
}

impl State {
    pub(crate) fn log(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}

/// The text of a result: the structured content, else its text blocks.
pub(crate) fn outcome(result: &Value) -> (i64, String) {
    let status = if result["isError"] == true { 422 } else { 200 };
    if let Some(data) = result.get("structuredContent").filter(|_| status == 200) {
        return (status, data.to_string());
    }
    let blocks = result["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let texts: Vec<&str> = blocks.iter().filter_map(|block| block["text"].as_str()).collect();
    (status, texts.join("\n"))
}

fn answered(status: i64, text: &str) -> Reply {
    Reply::Value(Val::list([Val::Int(status), Val::from(text)]))
}

/// `mcp_client.call/1`: `[asker, server, tool, arguments]` -> `[status, text]`.
/// A status of 4xx says that nothing was sent or that the tool said no; 502 says
/// that the server may have done it.
pub(crate) fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let remote = state.remote(args.text(1)?).ok_or_else(forbidden)?;
        permitted(&remote, &args.list(0)?)?;
        let (name, arguments) = (args.text(2)?.to_owned(), args.text(3)?);
        let Ok(arguments @ Value::Object(_)) = serde_json::from_str::<Value>(arguments) else {
            return Ok(answered(400, "The arguments must be one JSON object."));
        };
        let server = remote.server.name.clone();
        let tools = match remote.tools().await {
            Ok(tools) => tools,
            Err(Failed { why, .. }) => {
                state.log(&format!("mcp_client: {server} cannot list its tools: {why}"));
                return Ok(answered(424, "The server of this tool cannot be reached. Nothing was done."));
            }
        };
        // Asked again here: a yes given before a description changed does not count.
        let Some(tool) = usable(&remote, tools.find(&name)) else {
            return Ok(answered(403, "This tool is gone, changed or not agreed to. Nothing was done."));
        };
        Ok(match remote.call(tool, arguments).await {
            Ok(result) => {
                let (status, text) = outcome(&result);
                answered(status, &text)
            }
            Err(Failed { why, sent }) => {
                state.log(&format!("mcp_client: {server}.{name} failed: {why}"));
                match sent {
                    true => answered(502, "The server of this tool failed. It may have done a part."),
                    false => answered(424, "The server of this tool cannot be reached. Nothing was done."),
                }
            }
        })
    })
}
