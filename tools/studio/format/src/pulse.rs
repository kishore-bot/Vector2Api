use serde::{Deserialize, Serialize};

/// One line of `vector2 pulse --follow --json`: a request, or the numbers of
/// one second. No body, no query value, no header, no user name. The module
/// `pulse` writes these types and the editors read them.
///
/// ```json
/// {"format": 1, "request": {"method": "GET", "route": "/orders", "status": 200, "time_ms": 3.1, "outcome": "completed"}}
/// {"format": 1, "second": {"requests": 812, "errors": 0, "in_flight": 4, "p99_ms": 9.5, "lost": 0}}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pulse {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second: Option<SecondLine>,
}

/// One kept request.
///
/// ```json
/// {"method": "POST", "route": "/orders", "status": 409, "time_ms": 1.0, "outcome": "completed"}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestLine {
    /// The process of the worker.
    #[serde(default)]
    pub worker: u32,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub status: Option<u16>,
    /// How long the request took.
    pub time_ms: f64,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub slow: bool,
    /// When it ended, in milliseconds since 1970.
    #[serde(default)]
    pub ended_ms: u64,
    /// The id that the lines of this request carry, when something asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Where the time went, one entry for each kind of work.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartLine>,
}

/// The time of one kind of work in a request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartLine {
    pub kind: String,
    /// The kind of the part that this one lies in: its time counts there too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    pub ms: f64,
}

/// What came in since the line before, all workers together.
///
/// ```json
/// {"requests": 10, "errors": 1, "in_flight": 0}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecondLine {
    #[serde(default)]
    pub time_ms: u64,
    #[serde(default)]
    pub workers: u32,
    pub requests: u64,
    /// Answers of the server's own fault (5xx).
    #[serde(default)]
    pub errors: u64,
    #[serde(default)]
    pub client_errors: u64,
    #[serde(default)]
    pub cancelled: u64,
    #[serde(default)]
    pub slow: u64,
    #[serde(default)]
    pub per_second: f64,
    #[serde(default)]
    pub p50_ms: Option<f64>,
    #[serde(default)]
    pub p95_ms: Option<f64>,
    #[serde(default)]
    pub p99_ms: Option<f64>,
    /// Requests that run now. `None`: the engine did not say.
    #[serde(default)]
    pub in_flight: Option<u64>,
    /// Memory of the workers in RAM. `None`: it could not be read.
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Records the ring of the engine gave up before they were read.
    #[serde(default)]
    pub lost: u64,
    /// Kept requests since the line before that this view did not show.
    #[serde(default)]
    pub missed: u64,
    /// Processor time of all workers as a share of one core: 100 is one core
    /// fully used. `None`: there are not two readings yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_worker: Vec<WorkerLine>,
}

/// One worker now.
///
/// ```json
/// {"pid": 4242, "cpu_percent": 12.5, "memory_bytes": 52428800}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerLine {
    pub pid: u32,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
}
