//! `vector2 mcp-tools [SERVER]`: what each server offers, and the line to put into
//! `agreed` after reading it.

use v2_sdk::{Call, Reply, Val, Work};

use crate::remote::{Remote, Tools};
use crate::service::State;

/// A text of a server on one line, so that it cannot imitate the lines around it.
pub(crate) fn one_line(text: &str) -> String {
    text.chars().flat_map(|one| one.escape_debug()).collect()
}

fn shown(remote: &Remote, tools: &Tools) -> String {
    let server = &remote.server;
    let mut text = format!("[mcp_client.{}]\n", server.name);
    for tool in &tools.usable {
        let state = match (server.lists(&tool.name), server.agreed(&tool.name)) {
            (false, _) => "not allowed",
            (true, None) => "NOT AGREED",
            (true, Some(digest)) if digest == tool.digest => "agreed",
            (true, Some(_)) => "CHANGED since it was agreed",
        };
        text.push_str(&format!(
            "  {}  ({state}{})\n    {}\n    arguments: {}\n    agreed line: \"{} {}\"\n",
            tool.name,
            if tool.says_writes { ", says it changes things" } else { "" },
            one_line(&tool.about),
            one_line(&tool.schema),
            tool.name,
            tool.digest,
        ));
    }
    for (name, why) in &tools.refused {
        text.push_str(&format!("  {}  (cannot be used: {why})\n", one_line(name)));
    }
    text
}

/// `mcp_client.command/1`: `[entry, folder, words, flavor]` -> `[exit, text]`.
pub(crate) fn run(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let words = args.list(2)?;
        let wanted = if words.is_empty() { None } else { Some(words.text(0)?.to_owned()) };
        let (mut exit, mut text) = (0, String::new());
        for remote in &state.remotes {
            if wanted.as_ref().is_some_and(|name| *name != remote.server.name) {
                continue;
            }
            match remote.tools().await {
                Ok(tools) => text.push_str(&shown(remote, &tools)),
                Err(failed) => {
                    exit = 1;
                    text.push_str(&format!("[mcp_client.{}] {}\n", remote.server.name, failed.why));
                }
            }
        }
        if text.is_empty() {
            (exit, text) = (1, "There is no such server in vector.toml.\n".to_owned());
        }
        Ok(Reply::Value(Val::list([Val::Int(exit), Val::from(text)])))
    })
}
