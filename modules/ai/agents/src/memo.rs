//! One run: what is stored of it, and what the app gets.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use v2_sdk::Val;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
    #[default]
    Running,
    /// A tool waits for a yes.
    Waiting,
    Approved,
    Declined,
    Done,
    Stopped,
    Failed,
}

impl State {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::Declined => "declined",
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        let all = [Self::Running, Self::Waiting, Self::Approved, Self::Declined, Self::Done, Self::Stopped, Self::Failed];
        all.into_iter().find(|one| one.name() == name)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Proposed {
    pub(crate) id: String,
    /// The name as the model wrote it.
    pub(crate) name: String,
    pub(crate) arguments: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Answered {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) text: String,
}

/// The calls of one answer of the model, and the results made so far.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Turn {
    pub(crate) calls: Vec<Proposed>,
    pub(crate) results: Vec<Answered>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Step {
    pub(crate) tool: String,
    /// done, refused, failed, declined or uncertain.
    pub(crate) status: String,
}

/// Stored as one JSON text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Body {
    pub(crate) question: String,
    pub(crate) turns: Vec<Turn>,
    pub(crate) steps: Vec<Step>,
    /// The call that changes something and may be running now.
    pub(crate) inflight: Option<String>,
    pub(crate) input: i64,
    pub(crate) output: i64,
    pub(crate) asked: i64,
    pub(crate) answer: String,
}

/// The name of a tool as the declaration writes it, from the one the model sees.
pub(crate) fn written(model_name: &str) -> String {
    if let Some(remote) = model_name.strip_prefix("mcp__") {
        return format!("mcp:{}", remote.replacen("__", ".", 1));
    }
    if model_name == "memory__remember" {
        return crate::memory::TOOL.to_owned();
    }
    if model_name == "sandbox__python" {
        return crate::python::TOOL.to_owned();
    }
    match model_name.strip_prefix("rag__") {
        Some(source) => format!("rag:{source}"),
        None => model_name.replacen("__", ".", 1),
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Run {
    pub(crate) id: String,
    pub(crate) user: String,
    pub(crate) agent: String,
    pub(crate) state: State,
    /// The digest of the call that waits, or "".
    pub(crate) digest: String,
    pub(crate) body: Body,
}

impl Run {
    /// The call that has no result yet.
    pub(crate) fn pending(&self) -> Option<&Proposed> {
        let turn = self.body.turns.last()?;
        turn.calls.get(turn.results.len())
    }

    /// What a yes is for: this run, this place, this tool, these arguments.
    pub(crate) fn digest_of_pending(&self) -> Option<String> {
        let call = self.pending()?;
        let turn = self.body.turns.len();
        let place = self.body.turns.last()?.results.len();
        let mut hash = Sha256::new();
        for part in [&self.id, &self.agent, &self.user, &call.id, &call.name, &call.arguments] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        hash.update((turn as u64).to_le_bytes());
        hash.update((place as u64).to_le_bytes());
        Some(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// `[id, agent, state, text, steps, [input, output, calls], waiting]`, where
    /// `waiting` is NULL or `[approval, tool, arguments]`.
    pub(crate) fn cell(&self) -> Val {
        let steps = self.body.steps.iter();
        let steps = steps.map(|one| Val::list([Val::from(one.tool.as_str()), Val::from(one.status.as_str())]));
        let waiting = match (self.state, self.pending()) {
            (State::Waiting, Some(call)) => Val::list([
                Val::from(self.digest.as_str()),
                Val::from(written(&call.name)),
                Val::from(call.arguments.as_str()),
            ]),
            _ => Val::Null,
        };
        Val::list([
            Val::from(self.id.as_str()),
            Val::from(self.agent.as_str()),
            Val::from(self.state.name()),
            Val::from(self.body.answer.as_str()),
            Val::list(steps),
            Val::list([Val::Int(self.body.input), Val::Int(self.body.output), Val::Int(self.body.asked)]),
            waiting,
        ])
    }
}
