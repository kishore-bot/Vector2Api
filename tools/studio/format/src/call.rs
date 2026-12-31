use serde::{Deserialize, Serialize};

/// The answer of `vector2 call --json`. An answer of the app with any status is a
/// success of the command; `error` is set when no answer came.
///
/// ```json
/// {"format": 1, "status": 201, "time_ms": 12.4,
///  "headers": [{"name": "content-type", "value": "application/json"}],
///  "body": "{\"id\":481}", "cut": false}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Call {
    pub format: u32,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub time_ms: f64,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub body: String,
    /// The body was longer than the command keeps.
    #[serde(default)]
    pub cut: bool,
    /// In dev: what the request passed, and at the end what refused it. Empty from an
    /// app that does not say it.
    #[serde(default)]
    pub way: Vec<Step>,
}

/// One check of a request, or its handler.
///
/// ```json
/// {"step": "permission", "ok": false, "said": "E_FORBIDDEN: ...", "ms": 0.01}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// `route`, `login`, `permission`, `limits`, `input`, `guard` or `handler`.
    pub step: String,
    pub ok: bool,
    /// Who it was, which permission, or why it was refused.
    #[serde(default)]
    pub said: String,
    #[serde(default)]
    pub ms: f64,
}

/// ```json
/// {"name": "content-type", "value": "text/plain"}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}
