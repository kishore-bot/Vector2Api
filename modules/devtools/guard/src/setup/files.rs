//! The texts for each client, as their documents of December 2026 say.

use std::path::{Path, PathBuf};

use serde_json::json;

pub(super) struct Part {
    pub path: PathBuf,
    pub text: String,
    pub marker: &'static str,
}

fn part(path: &str, text: &str, marker: &'static str) -> Part {
    Part { path: path.into(), text: text.to_owned(), marker }
}

/// How every file calls us: `uv` finds the `.venv` of the project, also from a
/// subfolder, so no path of one computer stands in a file that Git keeps.
const RUN: &str = "uv run --no-sync vector2";

const MCP: &str = r#"{
  "mcpServers": {
    "vector2": { "command": "uv", "args": ["run", "--no-sync", "vector2", "context"] }
  }
}
"#;

const CURSOR_MCP: &str = r#"{
  "mcpServers": {
    "vector2": { "type": "stdio", "command": "uv", "args": ["run", "--no-sync", "vector2", "context"] }
  }
}
"#;

const CODEX_MCP: &str =
    "[mcp_servers.vector2]\ncommand = \"uv\"\nargs = [\"run\", \"--no-sync\", \"vector2\", \"context\"]\n";

const INSTRUCTIONS: &str = "## Vector2API\n\n\
Use the vector2 MCP server to learn what the project has. Do not guess, and do not write from memory:\n\
Vector2API is not FastAPI.\n\n\
1. Before you write code, call `find` with the task. Reuse what it finds.\n\
2. Call `guide` with what you need, such as `jobs` or `login`. Its examples are tested.\n\
3. A new feature starts with `vector2 new feature NAME`.\n\
4. Before you change or remove something, call `who_uses` and change every user.\n\
5. Follow `decisions`. When one is in your way, ask the person.\n\
6. After a change, call `check` and fix every `refuse` finding. An `ask` finding needs a person:\n   \
never work around it, and never run `guard grant` or `task start`.\n\
7. You are done when `check` refuses nothing, `vector2 check` is green and the tests pass.\n";

/// The same as a skill, for the clients that load one when it fits the task.
fn skill() -> String {
    format!(
        "---\nname: vector2\ndescription: How to write code in this Vector2API project. Use it before you add or \
         change a route, a service, a table, a job or a login.\n---\n\n{INSTRUCTIONS}"
    )
}

/// `{"PreToolUse": [...], "PostToolUse": [...], "Stop": [...]}` of Claude Code and Codex.
fn hooks(client: &str, before: &str, after: &str) -> String {
    let one = |when: &str, seconds: u32| {
        json!([{ "type": "command", "command": format!("{RUN} guard hook {client} {when}"), "timeout": seconds }])
    };
    text(&json!({ "hooks": {
        "PreToolUse": [{ "matcher": before, "hooks": one("before", 30) }],
        "PostToolUse": [{ "matcher": after, "hooks": one("after", 60) }],
        "Stop": [{ "hooks": one("end", 60) }],
    } }))
}

fn copilot_hooks() -> String {
    let one = |when: &str, seconds: u32| {
        let run = format!("{RUN} guard hook copilot {when}");
        json!([{ "type": "command", "bash": run, "powershell": run, "timeoutSec": seconds }])
    };
    text(&json!({ "version": 1, "hooks": {
        "preToolUse": one("before", 30), "postToolUse": one("after", 60), "agentStop": one("end", 60) } }))
}

/// A hook that fails lets the action through there, unless `failClosed` says no.
fn cursor_hooks() -> String {
    let run = |when: &str| format!("{RUN} guard hook cursor {when}");
    text(&json!({ "version": 1, "hooks": {
        "beforeShellExecution": [{ "command": run("before"), "failClosed": true }],
        "stop": [{ "command": run("end"), "loop_limit": 2 }] } }))
}

/// Antigravity counts paths from `.agents` and has no hook after a change that could
/// say something, so the end of the turn counts.
fn antigravity_hooks() -> String {
    let one = |when: &str, seconds: u32| {
        json!({ "type": "command", "command": format!("{RUN} guard hook antigravity {when}"), "timeout": seconds })
    };
    text(&json!({ "vector2-guard": {
        "PreToolUse": [{ "matcher": "write_file|edit_file|run_command", "hooks": [one("before", 30)] }],
        "Stop": [one("end", 60)] } }))
}

fn text(value: &serde_json::Value) -> String {
    let mut out = serde_json::to_string_pretty(value).unwrap_or_default();
    out.push('\n');
    out
}

pub(super) fn of(client: &str) -> Option<Vec<Part>> {
    let says = |path| part(path, INSTRUCTIONS, "## Vector2API");
    let skill = |folder: &str| part(&format!("{folder}/skills/vector2/SKILL.md"), &skill(), "name: vector2");
    Some(match client {
        "claude" => vec![
            part(".mcp.json", MCP, "\"vector2\""),
            part(".claude/settings.json", &hooks("claude", "Bash|PowerShell|Edit|Write|NotebookEdit", "Edit|Write|NotebookEdit"), "guard hook claude"),
            skill(".claude"),
            says("CLAUDE.md"),
        ],
        "codex" => vec![
            part(".codex/config.toml", CODEX_MCP, "[mcp_servers.vector2]"),
            part(".codex/hooks.json", &hooks("codex", "Bash|apply_patch", "apply_patch"), "guard hook codex"),
            skill(".agents"),
            says("AGENTS.md"),
        ],
        "copilot" => vec![
            part(".mcp.json", MCP, "\"vector2\""),
            part(".github/hooks/vector2.json", &copilot_hooks(), "guard hook copilot"),
            says(".github/copilot-instructions.md"),
        ],
        "cursor" => vec![
            part(".cursor/mcp.json", CURSOR_MCP, "\"vector2\""),
            part(".cursor/hooks.json", &cursor_hooks(), "guard hook cursor"),
            says("AGENTS.md"),
        ],
        "antigravity" => vec![
            part(".agents/mcp_config.json", MCP, "\"vector2\""),
            part(".agents/hooks.json", &antigravity_hooks(), "guard hook antigravity"),
            skill(".agents"),
            says("AGENTS.md"),
        ],
        _ => return None,
    })
}

/// What only the person can do, after the files are there.
pub(super) fn yours(client: &str) -> &'static str {
    match client {
        "claude" => "open Claude Code here, allow the MCP server vector2, and look at the hooks with /hooks",
        "codex" => "open Codex here, trust the project, type /hooks and allow the hooks of vector2",
        "copilot" => "open the project in VS Code or the Copilot CLI and allow the MCP server vector2",
        "cursor" => "open the project, allow the MCP server vector2, and look at the hooks in the settings",
        _ => "open the project in Antigravity and allow the tools of vector2 when it asks",
    }
}

/// The hook of Git itself, which every agent and person passes on a commit,
/// unless they say `--no-verify`.
pub(super) fn git(path: PathBuf, program: &Path) -> Vec<Part> {
    // The shell of Git on Windows takes `/` too, and reads `\\` its own way.
    let shown = program.display().to_string();
    let shown = if cfg!(windows) { shown.replace('\\', "/") } else { shown };
    let program = shown.replace('\'', "'\\''");
    let text = format!("#!/bin/sh\n# vector2 guard\nexec '{program}' gate\n");
    vec![Part { path, text, marker: "vector2 guard" }]
}
