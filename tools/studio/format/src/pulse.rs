use serde::{Deserialize, Serialize};

/// One line of `vector2 pulse --follow --json`: a request, or the numbers of
/// one second. No body, no query value, no header, no user name.
///
/// ```json
/// {"format": 1, "request": {"route": "GET /orders", "status": 200, "time_ms": 3.1, "outcome": "completed"}}
/// {"format": 1, "second": {"requests": 812, "errors": 0, "in_flight": 4, "p99_ms": 9.5, "lost": 0}}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pulse {
    pub format: u32,
    #[serde(default)]
    pub request: Option<RequestLine>,
    #[serde(default)]
    pub second: Option<SecondLine>,
}

/// ```json
/// {"route": "POST /orders", "status": 409, "time_ms": 1.0, "outcome": "error"}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestLine {
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub status: Option<u16>,
    pub time_ms: f64,
    #[serde(default)]
    pub outcome: String,
}

/// ```json
/// {"requests": 10, "errors": 1, "in_flight": 0}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecondLine {
    pub requests: u64,
    #[serde(default)]
    pub errors: u64,
    #[serde(default)]
    pub in_flight: u64,
    #[serde(default)]
    pub p99_ms: Option<f64>,
    /// Records the ring of the engine gave up before they were read.
    #[serde(default)]
    pub lost: u64,
}
