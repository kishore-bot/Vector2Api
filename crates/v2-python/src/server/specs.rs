//! What Python passes in: the operations, their parameters and the limits.

use std::time::Duration;

use http::{HeaderName, HeaderValue};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use v2_core::{Network, Param, Proxies, Value, response_header};
use v2_transport::{GrpcMethodSpec, Limits};

use crate::page::{PageSpec, RowSpec};
use crate::schema::{Builder, compile};

/// Where a handler argument comes from.
pub(super) enum Source {
    Caller,
    Path(usize, Argument),
    Query(usize, Argument),
    Body(Builder),
    /// The request parts, as `reply::request_parts` builds them.
    Request,
    /// The client's address, made into the class that the handler names.
    Client(Py<PyAny>),
}

/// A path or query parameter on its way to Python.
pub(super) struct Argument {
    builder: Builder,
    /// Used as it is, when the parameter was not sent.
    default: Option<Py<PyAny>>,
}

impl Argument {
    pub(super) fn build<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        match (value, &self.default) {
            (Value::Null, Some(default)) => Ok(default.bind(py).clone()),
            _ => self.builder.value(py, value),
        }
    }
}

/// `vector2.core.plan.Parameter`.
#[derive(FromPyObject)]
pub(super) struct ParameterSpec<'py> {
    name: String,
    /// `vector2.core.types.Shape`
    shape: Bound<'py, PyAny>,
    optional: bool,
    default: Py<PyAny>,
}

impl ParameterSpec<'_> {
    fn build(self) -> PyResult<(Param, Argument)> {
        let (ty, builder) = compile(&self.shape)?;
        let param = Param::new(&self.name, ty);
        // A sent value is never null, so null stands for the default.
        Ok(if self.optional {
            let default = Some(self.default);
            (param.or(Value::Null), Argument { builder, default })
        } else {
            let default = None;
            (param, Argument { builder, default })
        })
    }
}

#[derive(FromPyObject)]
pub(super) struct GrpcOperationSpec {
    rpc: String,
    request_name: String,
    response_name: String,
    http_method: String,
    http_path: String,
    path_names: Vec<String>,
    query_names: Vec<String>,
    has_body: bool,
    streaming: bool,
}

impl From<GrpcOperationSpec> for GrpcMethodSpec {
    fn from(spec: GrpcOperationSpec) -> Self {
        Self {
            rpc: spec.rpc,
            request_name: spec.request_name,
            response_name: spec.response_name,
            http_method: spec.http_method,
            http_path: spec.http_path,
            path_names: spec.path_names,
            query_names: spec.query_names,
            has_body: spec.has_body,
            streaming: spec.streaming,
        }
    }
}

/// `vector2.core.plan.Operation`.
#[derive(FromPyObject)]
pub(super) struct OperationSpec<'py> {
    pub(super) name: String,
    pub(super) method: String,
    pub(super) path: String,
    pub(super) public: bool,
    pub(super) allow: Option<String>,
    pub(super) call: Py<PyAny>,
    pub(super) is_async: bool,
    pub(super) streams: bool,
    pub(super) essential: bool,
    pub(super) rate_spec: Option<(u32, u32)>,
    pub(super) adaptive_spec: Option<(u16, u16, u32)>,
    /// Number of the unit, and how many requests it takes at once.
    pub(super) gate: Option<(usize, usize)>,
    pub(super) path_params: Vec<ParameterSpec<'py>>,
    pub(super) query_params: Vec<ParameterSpec<'py>>,
    /// Answers carry an `ETag`, and a matching request gets 304.
    pub(super) etag: bool,
    /// `ClientAddress`, for a handler that asks for it.
    pub(super) client_type: Option<Py<PyAny>>,
    pub(super) body: Option<Bound<'py, PyAny>>,
    pub(super) sources: Vec<(String, usize)>,
    /// A page that the engine answers without Python.
    pub(super) page: Option<PageSpec<'py>>,
    /// One row by its key, which the engine answers without Python.
    pub(super) row: Option<RowSpec<'py>>,
    /// The handler gets an `Again` instead of its arguments.
    pub(super) fresh: bool,
    /// The route reads an `Idempotency-Key`.
    pub(super) keyed: bool,
    /// The route gets the request parts as its first argument.
    pub(super) request: bool,
    /// A `@raw` route: its body is bytes, and the handler gets a `Request`.
    pub(super) raw: bool,
    /// The class of a `Reply`, for an operation that may return one.
    pub(super) reply_type: Option<Py<PyAny>>,
    /// Headers and body of a route that always gives the same answer, such as
    /// `/openapi.json`. The engine answers it without Python.
    pub(super) fixed: Option<(Vec<(String, String)>, PyBackedBytes)>,
}

/// `vector2.Limits`. Times are in seconds.
#[derive(FromPyObject)]
pub(super) struct LimitsSpec {
    max_connections: usize,
    tcp_connections: usize,
    tcp_connections_per_address: usize,
    max_streams_per_connection: u32,
    max_inflight: usize,
    max_live: usize,
    pub(super) max_queue: usize,
    pub(super) max_wait: f64,
    max_memory: Option<u64>,
    pub(super) tenant_inflight: Option<usize>,
    pub(super) tenant_rate: Option<f64>,
    pub(super) tenant_burst: u32,
    max_header_bytes: u64,
    max_body_bytes: usize,
    handshake_timeout: f64,
    idle_timeout: f64,
    request_deadline: f64,
    write_timeout: f64,
    drain: f64,
}

impl LimitsSpec {
    pub(super) fn build(&self) -> PyResult<Limits> {
        let seconds = |name: &str, value: f64| {
            Duration::try_from_secs_f64(value)
                .map_err(|_| PyValueError::new_err(format!("Limits.{name} must be 0 or more")))
        };
        Ok(Limits {
            max_connections: self.max_connections,
            tcp_connections: self.tcp_connections,
            tcp_connections_per_address: self.tcp_connections_per_address,
            max_streams_per_connection: self.max_streams_per_connection,
            max_inflight: self.max_inflight,
            max_live: self.max_live,
            max_memory: self.max_memory,
            max_header_bytes: self.max_header_bytes,
            max_body_bytes: self.max_body_bytes,
            handshake_timeout: seconds("handshake_timeout", self.handshake_timeout)?,
            idle_timeout: seconds("idle_timeout", self.idle_timeout)?,
            request_deadline: seconds("request_deadline", self.request_deadline)?,
            write_timeout: seconds("write_timeout", self.write_timeout)?,
            drain: seconds("drain", self.drain)?,
        })
    }
}

/// The parameters for the engine, and how to build each argument.
type Compiled = (Vec<Param>, Vec<Option<Argument>>);

pub(super) fn edge_headers(pairs: &[(String, String)]) -> PyResult<Vec<(HeaderName, HeaderValue)>> {
    pairs
        .iter()
        .map(|(name, value)| {
            response_header(name, value)
                .map_err(|problem| PyValueError::new_err(format!("header {name} {problem}")))
        })
        .collect()
}

pub(super) fn edge_proxies(trusted: &[String], header: &str) -> PyResult<Proxies> {
    let networks = trusted
        .iter()
        .map(|text| Network::parse(text))
        .collect::<Option<_>>();
    networks
        .and_then(|networks| Proxies::new(networks, header))
        .ok_or_else(|| PyValueError::new_err("check the networks and header of [proxy]"))
}

pub(super) fn build(params: Vec<ParameterSpec<'_>>) -> PyResult<Compiled> {
    let built = params.into_iter().map(ParameterSpec::build);
    let built = built.collect::<PyResult<Vec<_>>>()?;
    Ok(built.into_iter().map(|(p, arg)| (p, Some(arg))).unzip())
}
