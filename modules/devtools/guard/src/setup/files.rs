//! The texts for each client, as their documents of December 2026 say.

use std::path::{Path, PathBuf};

pub(super) struct Part {
    pub path: PathBuf,
    pub text: String,
    pub marker: &'static str,
}

fn part(path: &str, text: &str, marker: &'static str) -> Part {
    Part { path: path.into(), text: text.to_owned(), marker }
}

const MCP: &str = r#"{
  "mcpServers": {
    "vector2": { "command": "vector2", "args": ["context"] }
  }
}
"#;

const INSTRUCTIONS: &str = "## Vector2API\n\n\
Use the vector2 MCP server to learn what the project has. Do not guess.\n\n\
1. Before you write code, call `find` with the task. Reuse what it finds.\n\
2. Before you change or remove something, call `who_uses` and change every user.\n\
3. Follow `decisions`. When one is in your way, ask the person.\n\
4. After a change, call `check` and fix every `refuse` finding. An `ask` finding needs a person:\n   \
never work around it, and never run `guard grant` or `task start`.\n";

const CLAUDE_HOOKS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash|PowerShell|Edit|Write|NotebookEdit",
        "hooks": [{ "type": "command", "command": "vector2 guard hook claude before", "timeout": 30 }] }
    ],
    "PostToolUse": [
      { "matcher": "Edit|Write|NotebookEdit",
        "hooks": [{ "type": "command", "command": "vector2 guard hook claude after", "timeout": 60 }] }
    ]
  }
}
"#;

const CODEX_MCP: &str = "[mcp_servers.vector2]\ncommand = \"vector2\"\nargs = [\"context\"]\n";

const CODEX_HOOKS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash|apply_patch",
        "hooks": [{ "type": "command", "command": "vector2 guard hook codex before", "timeout": 30 }] }
    ],
    "PostToolUse": [
      { "matcher": "apply_patch",
        "hooks": [{ "type": "command", "command": "vector2 guard hook codex after", "timeout": 60 }] }
    ]
  }
}
"#;

const COPILOT_HOOKS: &str = r#"{
  "version": 1,
  "hooks": {
    "preToolUse": [
      { "type": "command", "bash": "vector2 guard hook copilot before", "timeoutSec": 30 }
    ],
    "postToolUse": [
      { "type": "command", "bash": "vector2 guard hook copilot after", "timeoutSec": 60 }
    ]
  }
}
"#;

pub(super) fn of(client: &str) -> Option<Vec<Part>> {
    let text = |path| part(path, INSTRUCTIONS, "## Vector2API");
    Some(match client {
        "claude" => vec![
            part(".mcp.json", MCP, "\"vector2\""),
            part(".claude/settings.json", CLAUDE_HOOKS, "guard hook claude"),
            text("CLAUDE.md"),
        ],
        "codex" => vec![
            part(".codex/config.toml", CODEX_MCP, "[mcp_servers.vector2]"),
            part(".codex/hooks.json", CODEX_HOOKS, "guard hook codex"),
            text("AGENTS.md"),
        ],
        "copilot" => vec![
            part(".mcp.json", MCP, "\"vector2\""),
            part(".github/hooks/vector2.json", COPILOT_HOOKS, "guard hook copilot"),
            text(".github/copilot-instructions.md"),
        ],
        _ => return None,
    })
}

/// The hook of Git itself, which every agent and person passes on a commit,
/// unless they say `--no-verify`.
pub(super) fn git(path: PathBuf, program: &Path) -> Vec<Part> {
    let program = program.display().to_string().replace('\'', "'\\''");
    let text = format!("#!/bin/sh\n# vector2 guard\nexec '{program}' gate\n");
    vec![Part { path, text, marker: "vector2 guard" }]
}
