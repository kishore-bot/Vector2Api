use serde::{Deserialize, Serialize};

use crate::Place;

/// The answer of `vector2 check --json`.
///
/// ```json
/// {"format": 1, "problems": [{"code": "border.import", "level": "error",
///   "text": "orders imports the repo of payments",
///   "at": {"file": "features/orders/service.py", "line": 3, "column": 1},
///   "fix": {"text": "Import from api", "edits": [{"file": "features/orders/service.py",
///     "line": 3, "column": 1, "end_line": 3, "end_column": 40,
///     "new_text": "from features.payments.api import Payments"}]},
///   "why": "one line", "ideas": [{"text": "the best way out"}]}]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub format: u32,
    #[serde(default)]
    pub problems: Vec<Problem>,
}

/// ```json
/// {"code": "setting.cors", "level": "warning", "text": "cors allows every origin"}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Problem {
    #[serde(default)]
    pub code: String,
    pub level: Level,
    pub text: String,
    /// Left out when the problem has no line, such as a missing package.
    #[serde(default)]
    pub at: Option<Place>,
    #[serde(default)]
    pub fix: Option<Fix>,
    /// Why it is bad, in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The ways out, the best first. `fix` is the first of them for older readers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ideas: Vec<Fix>,
}

/// ```json
/// "error"
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Error,
    Warning,
    Info,
    #[serde(other)]
    Unknown,
}

/// What to do. Without `edits` the text is advice only.
///
/// ```json
/// {"text": "Add allow= to the route", "edits": []}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fix {
    pub text: String,
    #[serde(default)]
    pub edits: Vec<Edit>,
}

/// Replaces the text between two places of one file. The end is not included.
///
/// ```json
/// {"file": "app.py", "line": 1, "column": 1, "end_line": 1, "end_column": 1,
///  "new_text": "from vector2 import App\n"}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edit {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub new_text: String,
}
