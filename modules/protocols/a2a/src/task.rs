//! An agent run as a task of the protocol. The task id is the run id, and also
//! its context id: a run keeps no other conversation.

use serde::Deserialize;
use serde_json::{Value, json};
use v2_sdk::Val;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunState {
    Running,
    /// Waits for a yes of somebody who may give it.
    Waiting,
    /// Answered; a message of the user lets it go on.
    Answered,
    Done,
    Stopped,
    Failed,
}

impl RunState {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "approved" | "declined" => Self::Answered,
            "done" => Self::Done,
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Running => "TASK_STATE_WORKING",
            Self::Waiting | Self::Answered => "TASK_STATE_INPUT_REQUIRED",
            Self::Done => "TASK_STATE_COMPLETED",
            Self::Stopped => "TASK_STATE_CANCELED",
            Self::Failed => "TASK_STATE_FAILED",
        }
    }

    pub(crate) fn ended(self) -> bool {
        matches!(self, Self::Done | Self::Stopped | Self::Failed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) id: String,
    /// `Unit.method` of the agent.
    pub(crate) agent: String,
    pub(crate) state: RunState,
    /// The answer of the model. For a failed run it names settings: not sent.
    pub(crate) text: String,
}

/// The fields of the `Agent` answer of a route that are used.
#[derive(Deserialize)]
struct Answer {
    run: String,
    agent: String,
    state: String,
    text: String,
}

impl Run {
    /// `[id, agent, state, text, steps, usage, waiting]` of the module `agents`.
    /// The tool and the arguments that wait are left where they are.
    pub(crate) fn from_cell(cell: &Val) -> Option<Self> {
        let Val::List(items) = cell else { return None };
        let [Val::Text(id), Val::Text(agent), Val::Text(state), Val::Text(text), ..] = items.as_slice() else {
            return None;
        };
        Some(Self { id: id.clone(), agent: agent.clone(), state: RunState::parse(state)?, text: text.clone() })
    }

    /// The body that the route of an agent answers.
    pub(crate) fn from_answer(body: &[u8]) -> Option<Self> {
        let answer: Answer = serde_json::from_slice(body).ok()?;
        let state = RunState::parse(&answer.state)?;
        Some(Self { id: answer.run, agent: answer.agent, state, text: answer.text })
    }

    pub(crate) fn status(&self) -> Value {
        let words = match self.state {
            RunState::Waiting => Some(
                "A step waits for the approval of somebody who may give it, in the app. A message cannot approve.",
            ),
            RunState::Answered => Some("The step was answered. The task can go on."),
            RunState::Failed => Some("The agent could not finish this task."),
            _ => None,
        };
        let mut status = json!({"state": self.state.name()});
        if let Some(words) = words {
            status["message"] = json!({
                "messageId": format!("{}-status", self.id),
                "contextId": self.id,
                "taskId": self.id,
                "role": "ROLE_AGENT",
                "parts": [{"text": words}],
            });
        }
        status
    }

    /// The answer, when there is one.
    pub(crate) fn artifact(&self) -> Option<Value> {
        (self.state == RunState::Done && !self.text.is_empty())
            .then(|| json!({"artifactId": "answer", "parts": [{"text": self.text, "mediaType": "text/plain"}]}))
    }

    pub(crate) fn task(&self, artifacts: bool) -> Value {
        let mut task = json!({"id": self.id, "contextId": self.id, "status": self.status()});
        if artifacts && let Some(artifact) = self.artifact() {
            task["artifacts"] = json!([artifact]);
        }
        task
    }
}

/// An id that the module `agents` can have made. Others are not asked for.
pub(crate) fn plausible_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
