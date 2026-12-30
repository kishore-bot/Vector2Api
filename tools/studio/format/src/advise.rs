use serde::{Deserialize, Serialize};

use crate::{Edit, Place, Problem};

/// The answer of `vector2 advise --json`.
///
/// ```json
/// {"format": 1, "status": {"configured": true, "model": "m", "used": 0, "limit": 100000},
///  "problems": [], "ideas": [], "changes": [], "notes": []}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Advise {
    pub format: u32,
    /// Why nothing could be done, in words for the developer.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub status: AiStatus,
    /// `--show`: exactly what would be sent. Nothing was.
    #[serde(default)]
    pub sent: Option<String>,
    /// The problems of the engine, with what the model says about each.
    #[serde(default)]
    pub problems: Vec<Advised>,
    #[serde(default)]
    pub summary: String,
    /// What the assistant said to the question of `--ask`.
    #[serde(default)]
    pub answer: String,
    /// Ideas for the app as a whole.
    #[serde(default)]
    pub ideas: Vec<String>,
    /// Proposed changes. None was applied.
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiStatus {
    pub configured: bool,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// Where the questions and the key go: `base_url` after the defaults.
    #[serde(default)]
    pub address: String,
    /// The name of the secret, never its value.
    #[serde(default)]
    pub key: Option<String>,
    /// Tokens of today and the most of one day.
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub limit: u64,
    /// It is Vector2 AI, which needs no key.
    #[serde(default)]
    pub hosted: bool,
    /// Vector2 AI is open, so it can be chosen.
    #[serde(default)]
    pub open: bool,
    /// Vector2 AI waits for a yes: what a person reads before it.
    #[serde(default)]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Advised {
    pub problem: Problem,
    /// What the model says; empty without one.
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub ideas: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub title: String,
    #[serde(default)]
    pub at: Option<Place>,
    pub edits: Vec<Edit>,
    /// Whether `vector2 check` passed with it in a copy. That runs its code, so
    /// it happens only when the developer asks.
    #[serde(default)]
    pub checked: bool,
}
