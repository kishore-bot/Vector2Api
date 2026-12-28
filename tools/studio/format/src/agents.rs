//! What AI agents did: the files the module `agents` and the MCP server for
//! coding agents write to `.vector/pulse/agents/`, and the answer of
//! `vector2 pulse --agents --json`. Names, times, numbers and codes; texts only
//! with `[pulse] agent_texts` in `dev`.

use serde::{Deserialize, Serialize};

/// ```json
/// {"format": 1, "agents": [{"run": "r1", "agent": "Help.ask", "state": "done"}], "coding": []}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentsView {
    pub format: u32,
    /// When the file was written. A writer with a run at work writes each second.
    #[serde(default)]
    pub written_ms: u64,
    /// The runs of the agents of the app, the newest first.
    #[serde(default)]
    pub agents: Vec<AgentRun>,
    /// The tools that coding agents asked our MCP server for, the newest first.
    #[serde(default)]
    pub coding: Vec<ToolAsk>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentRun {
    pub run: String,
    pub agent: String,
    /// thinking, tool, waiting, done, failed, stopped, or lost (its worker ended).
    pub state: String,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// The limit that stopped the run, such as `max_rounds`.
    #[serde(default)]
    pub limit: Option<String>,
    /// The code of the error that ended the run.
    #[serde(default)]
    pub error: Option<String>,
    /// Old steps that fell out of the list.
    #[serde(default)]
    pub dropped_steps: u64,
    #[serde(default)]
    pub question: Option<String>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub steps: Vec<AgentStep>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentStep {
    #[serde(default)]
    pub id: u64,
    /// model, tool, guard or approval.
    pub kind: String,
    pub name: String,
    /// running, done, failed, refused, uncertain, asked, approved or declined.
    pub status: String,
    #[serde(default)]
    pub at_ms: u64,
    /// `None` while it runs.
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub code: Option<String>,
    /// The arguments of a tool call.
    #[serde(default)]
    pub text: Option<String>,
}

/// One tool call of a coding agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolAsk {
    pub tool: String,
    #[serde(default)]
    pub at_ms: u64,
    #[serde(default)]
    pub ms: u64,
    #[serde(default)]
    pub ok: bool,
}
