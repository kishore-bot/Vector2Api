//! Runs the HTTP/3 server on its own thread and Python handlers on the
//! asyncio thread.

use crate::wake::{Fd, tcp_from_raw, tcp_into_raw, udp_from_raw, udp_into_raw};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::Duration;

use http::{HeaderName, HeaderValue, StatusCode};
use pyo3::exceptions::{PyKeyboardInterrupt, PyRuntimeError, PySystemExit, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use pyo3::types::{PyDict, PyTuple};
#[cfg(target_os = "linux")]
use rustix::process::{Signal, set_parent_process_death_signal};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use v2_core::error::error_response;
use v2_core::pulse::SpanKind;
use v2_core::route_limits::{AdaptiveLimit, RouteRate, local_rates};
use v2_core::{
    Access, App, Authenticator, Caller, CookieLogin, Data, Error, Gate, Identity,
    IdentityAuthenticator, MAX_PERMISSIONS, Network, Param, Proxies, QuerySchema, RawRequest,
    Response, Route, StaticTokens, TenantLimits, Tenants, Value, response_header, valid_permission,
};
use v2_db::QueryObserver;
use v2_transport::{
    GraphqlPlan, GrpcMethodSpec, GrpcPlan, Http3, Limits, Listen, Listeners, Seat, Sessions, Stats,
    TcpOptions, TcpPort, TcpServer, Tls, WebTransport, serve_both,
};

use crate::access::RoleTable;
use crate::database::Database;
use crate::encode::Encoder;
use crate::inbox::{Answer, Inbox, Job, Message, operation};
use crate::login::ApiKeys;
use crate::oidc::Oidc;
use crate::page::{self, PageSpec, RowSpec};
use crate::pipe::Sink;
use crate::pulse::{Pulse, Trace};
use crate::reply;
use crate::schema::{Builder, compile};

/// Requests started per turn of the asyncio loop.
const BATCH: usize = 32;

/// Where a handler argument comes from.
enum Source {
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
struct Argument {
    builder: Builder,
    /// Used as it is, when the parameter was not sent.
    default: Option<Py<PyAny>>,
}

impl Argument {
    fn build<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        match (value, &self.default) {
            (Value::Null, Some(default)) => Ok(default.bind(py).clone()),
            _ => self.builder.value(py, value),
        }
    }
}

struct Handler {
    name: String,
    call: Py<PyAny>,
    args: Vec<Source>,
    is_async: bool,
    /// The last argument is a `Sink`.
    streams: bool,
    /// Gets one `Again`, which makes the arguments as often as it is called.
    fresh: bool,
    /// The class of a `Reply`. Set only for operations that may return one.
    reply_type: Option<Py<PyAny>>,
}

/// `vector2.core.plan.Parameter`.
#[derive(FromPyObject)]
struct ParameterSpec<'py> {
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
struct GrpcOperationSpec {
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
struct OperationSpec<'py> {
    name: String,
    method: String,
    path: String,
    public: bool,
    allow: Option<String>,
    call: Py<PyAny>,
    is_async: bool,
    streams: bool,
    essential: bool,
    rate_spec: Option<(u32, u32)>,
    adaptive_spec: Option<(u16, u16, u32)>,
    /// Number of the unit, and how many requests it takes at once.
    gate: Option<(usize, usize)>,
    path_params: Vec<ParameterSpec<'py>>,
    query_params: Vec<ParameterSpec<'py>>,
    /// Answers carry an `ETag`, and a matching request gets 304.
    etag: bool,
    /// `ClientAddress`, for a handler that asks for it.
    client_type: Option<Py<PyAny>>,
    body: Option<Bound<'py, PyAny>>,
    sources: Vec<(String, usize)>,
    /// A page that the engine answers without Python.
    page: Option<PageSpec<'py>>,
    /// One row by its key, which the engine answers without Python.
    row: Option<RowSpec<'py>>,
    /// The handler gets an `Again` instead of its arguments.
    fresh: bool,
    /// The route reads an `Idempotency-Key`.
    keyed: bool,
    /// The route gets the request parts as its first argument.
    request: bool,
    /// A `@raw` route: its body is bytes, and the handler gets a `Request`.
    raw: bool,
    /// The class of a `Reply`, for an operation that may return one.
    reply_type: Option<Py<PyAny>>,
    /// Headers and body of a route that always gives the same answer, such as
    /// `/openapi.json`. The engine answers it without Python.
    fixed: Option<(Vec<(String, String)>, PyBackedBytes)>,
}

struct FixedAuth {
    tokens: StaticTokens,
    /// Tenant and user of each caller.
    people: Vec<(String, String)>,
    permissions: Vec<Vec<String>>,
    rate_subjects: Vec<Option<(String, String)>>,
}

impl Authenticator for FixedAuth {
    fn verify(&self, token: &[u8]) -> Option<Caller> {
        self.tokens.verify(token)
    }

    fn permits(&self, caller: Caller, permission: &str) -> bool {
        self.permissions
            .get(caller.id as usize)
            .is_some_and(|names| names.iter().any(|name| name == permission))
    }

    fn member(&self, caller: Caller) -> Option<(&str, &str, &[String])> {
        let at = caller.id as usize;
        let (tenant, user) = self.people.get(at)?;
        Some((tenant, user, self.permissions.get(at)?))
    }

    fn rate_subject(&self, caller: Caller) -> Option<(&str, &str)> {
        self.rate_subjects
            .get(caller.id as usize)?
            .as_ref()
            .map(|(tenant, account)| (tenant.as_str(), account.as_str()))
    }
}

/// `vector2.Limits`. Times are in seconds.
#[derive(FromPyObject)]
struct LimitsSpec {
    max_connections: usize,
    tcp_connections: usize,
    tcp_connections_per_address: usize,
    max_streams_per_connection: u32,
    max_inflight: usize,
    max_queue: usize,
    max_wait: f64,
    max_memory: Option<u64>,
    tenant_inflight: Option<usize>,
    tenant_rate: Option<f64>,
    tenant_burst: u32,
    max_header_bytes: u64,
    max_body_bytes: usize,
    handshake_timeout: f64,
    idle_timeout: f64,
    request_deadline: f64,
    write_timeout: f64,
    drain: f64,
}

impl LimitsSpec {
    fn build(&self) -> PyResult<Limits> {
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

/// The request that a result belongs to, and the handler that answers it.
#[derive(Clone, Copy)]
struct Who {
    id: u64,
    handler: usize,
}

/// A handler that is waiting for something.
struct Waiting {
    task: Py<PyAny>,
    handler: usize,
    output: Output,
    trace: Option<Trace>,
}

/// Where the result of a handler goes.
enum Output {
    Once(oneshot::Sender<Answer>),
    Stream(Py<Sink>),
}

impl Output {
    fn clone_sink(&self, py: Python<'_>) -> Option<Py<Sink>> {
        match self {
            Self::Once(_) => None,
            Self::Stream(sink) => Some(sink.clone_ref(py)),
        }
    }
}

/// What the asyncio loop provides once the server has started.
struct Loop {
    task_type: Py<PyAny>,
    /// `loop=..., eager_start=True`
    task_options: Py<PyDict>,
    event_loop: Py<PyAny>,
    /// `contextvars.copy_context`
    copy_context: Py<PyAny>,
}

struct Net {
    thread: JoinHandle<Option<usize>>,
    stop: UnboundedSender<()>,
    stats: StatsReader,
    activity: ActivityReader,
}

impl Net {
    fn close(self) -> (Option<usize>, Stats) {
        let _ = self.stop.send(());
        let _ = self.stop.send(());
        drop(self.stop);
        (self.thread.join().ok().flatten(), (self.stats)())
    }
}

// Python may collect the object on another thread. Loop operations still
// belong to its owner, and shared state can safely be dropped by any thread.
#[pyclass(module = "vector2._native")]
pub(crate) struct Server {
    owner: ThreadId,
    inbox: Mutex<Option<Arc<Inbox>>>,
    handlers: Vec<Handler>,
    callers: Vec<Py<PyAny>>,
    /// Tenant and user of each caller, when the app has roles.
    people: Vec<(String, String)>,
    caller_type: Option<Py<PyAny>>,
    /// Base class of errors that are meant for the client.
    public_error: Py<PyAny>,
    /// Called as `on_error(handler_name, exception)`.
    on_error: Py<PyAny>,
    /// Called as `on_stopped(cut_off)`.
    on_stopped: Mutex<Option<Py<PyAny>>>,
    /// ContextVar inherited by each task launched for a traced request.
    trace_context: Option<Py<PyAny>>,
    /// A call that waited longer than this is refused instead of started.
    max_wait: Duration,
    encoder: Arc<Encoder>,
    waiting: Mutex<HashMap<u64, Waiting>>,
    /// Taken by `start`.
    ready: Mutex<Option<(App, Limits)>>,
    event_loop: Mutex<Option<Arc<Loop>>>,
    net: Mutex<Option<Net>>,
    final_stats: OnceLock<Stats>,
}

#[pymethods]
impl Server {
    #[new]
    #[pyo3(signature = (
        operations, tokens, limits, *, public_error, on_error, on_stopped, database=None,
        oidc=None, caller_type=None, pulse=None, trace_context=None, problem_details=false,
        rate_fds=None, query_observer=None, roles=None, headers=Vec::new(), proxies=None,
        api_keys=None, cookie=None
    ))]
    #[allow(clippy::too_many_arguments)] // as Python calls it, with names
    fn new(
        py: Python<'_>,
        operations: Vec<OperationSpec<'_>>,
        tokens: Vec<(String, Py<PyAny>)>,
        limits: LimitsSpec,
        public_error: Py<PyAny>,
        on_error: Py<PyAny>,
        on_stopped: Py<PyAny>,
        database: Option<PyRef<'_, Database>>,
        oidc: Option<PyRef<'_, Oidc>>,
        caller_type: Option<Py<PyAny>>,
        pulse: Option<PyRef<'_, Pulse>>,
        trace_context: Option<Py<PyAny>>,
        problem_details: bool,
        rate_fds: Option<Vec<Fd>>,
        query_observer: Option<Py<PyAny>>,
        roles: Option<PyRef<'_, RoleTable>>,
        headers: Vec<(String, String)>,
        proxies: Option<(Vec<String>, String)>,
        api_keys: Option<PyRef<'_, ApiKeys>>,
        cookie: Option<(String, Vec<String>)>,
    ) -> PyResult<Self> {
        let roles = roles.map(|roles| roles.0.clone());
        let oidc = oidc.map(|oidc| oidc.0.clone());
        if oidc.is_some() && !tokens.is_empty() {
            return Err(PyValueError::new_err("choose OIDC or fixed tokens"));
        }
        if (oidc.is_some() || roles.is_some()) && caller_type.is_none() {
            return Err(PyValueError::new_err(
                "OIDC and roles need the Caller class",
            ));
        }
        let identities: Option<Arc<dyn IdentityAuthenticator>> = match (&oidc, api_keys) {
            (None, Some(_)) => {
                return Err(PyValueError::new_err("API keys need the token verifier"));
            }
            (None, None) => None,
            (Some(jwt), None) => Some(jwt.clone()),
            (Some(jwt), Some(keys)) => Some(keys.with(jwt.clone())),
        };
        let cookie = cookie.map(|(name, origins)| {
            Arc::new(CookieLogin {
                name: name.into(),
                origins: origins.into_iter().map(Into::into).collect(),
            })
        });
        let inbox = Inbox::new(limits.max_queue)?;
        let uses_rates = operations.iter().any(|op| op.rate_spec.is_some());
        #[cfg(target_os = "linux")]
        let rates = if !uses_rates {
            None
        } else if let Some(fds) = rate_fds {
            Some(v2_transport::shared_rates::open(&fds)?)
        } else {
            Some(local_rates())
        };
        #[cfg(not(target_os = "linux"))]
        let rates = {
            if rate_fds.is_some() {
                return Err(PyValueError::new_err("Shared caller rates need Linux"));
            }
            uses_rates.then(local_rates)
        };
        // Several tokens can belong to one tenant.
        let mut numbers = HashMap::new();
        let mut known = Vec::new();
        let mut permissions = Vec::new();
        let mut people = Vec::new();
        let mut rate_subjects = Vec::new();
        for ((token, caller), id) in tokens.iter().zip(0u32..) {
            let name: String = caller.getattr(py, intern!(py, "tenant"))?.extract(py)?;
            if uses_rates {
                let subject: Option<String> = caller
                    .getattr(py, intern!(py, "_rate_subject"))?
                    .extract(py)?;
                rate_subjects.push(subject.map(|subject| (name.clone(), subject)));
            }
            let user = caller.getattr(py, intern!(py, "user_id"))?.extract(py)?;
            people.push((name.clone(), user));
            let next = numbers.len() as u32;
            let tenant = *numbers.entry(name).or_insert(next);
            known.push((token.as_str(), Caller { id, tenant }));
            let names = caller.getattr(py, intern!(py, "permissions"))?;
            let names = names.bind(py).cast::<PyTuple>()?;
            if names.len() > MAX_PERMISSIONS {
                return Err(PyValueError::new_err(
                    "Caller needs at most 64 permission names",
                ));
            }
            let names: Vec<String> = names.as_any().extract()?;
            if names.iter().any(|name| !valid_permission(name)) {
                return Err(PyValueError::new_err("Check the caller's permission names"));
            }
            permissions.push(names);
        }
        let auth = Arc::new(FixedAuth {
            tokens: StaticTokens::new(&known),
            people: people.clone(),
            permissions,
            rate_subjects,
        });
        // The name of each tenant number, for pages.
        let mut names: Vec<_> = numbers
            .iter()
            .map(|(name, n)| (*n, name.as_str()))
            .collect();
        names.sort_unstable();
        let names: Arc<[Box<str>]> = names.into_iter().map(|(_, name)| name.into()).collect();
        let per_tenant = TenantLimits {
            inflight: limits.tenant_inflight,
            rate: limits.tenant_rate.map(|rate| (rate, limits.tenant_burst)),
        };
        let tenants = Arc::new(if oidc.is_some() {
            Tenants::dynamic(per_tenant)
        } else {
            Tenants::new(numbers.len(), per_tenant)
        });
        let mut gates = HashMap::new();
        let max_wait = Duration::try_from_secs_f64(limits.max_wait)
            .map_err(|_| PyValueError::new_err("Limits.max_wait must be 0 or more"))?;
        let mut routes = Vec::new();
        let mut handlers = Vec::new();
        for (index, mut spec) in operations.into_iter().enumerate() {
            let method = http::Method::from_bytes(spec.method.as_bytes())
                .map_err(|e| PyValueError::new_err(e.to_string()))?;
            let (path_params, mut path_args) = build(spec.path_params)?;
            let (query_params, mut query_args) = build(spec.query_params)?;
            let (body_type, mut body) = match &spec.body {
                Some(shape) => compile(shape).map(|(ty, builder)| (Some(ty), Some(builder)))?,
                None => (None, None),
            };
            let found = database.as_deref();
            if let Some((headers, body)) = spec.fixed.take() {
                let headers = headers
                    .iter()
                    .map(|(name, value)| {
                        response_header(name, value).map_err(|problem| {
                            let message = format!("{}: header {name} {problem}", spec.name);
                            PyValueError::new_err(message)
                        })
                    })
                    .collect::<PyResult<_>>()?;
                let body = bytes::Bytes::copy_from_slice(&body);
                let route = Route::fixed(method, &spec.path, headers, body);
                routes.push(route.essential(spec.essential));
                // The inbox finds a handler by the number of its route, so this one keeps its place.
                handlers.push(Handler {
                    name: spec.name,
                    call: spec.call,
                    args: Vec::new(),
                    is_async: false,
                    streams: false,
                    fresh: false,
                    reply_type: None,
                });
                continue;
            }
            let observe: Option<QueryObserver> = if spec.page.is_some() || spec.row.is_some() {
                query_observer.as_ref().map(|callback| {
                    let callback = callback.clone_ref(py);
                    let name = spec.name.clone();
                    Arc::new(move |sql: &str| {
                        // Only TestApp and vector dev --sql opt in to a Python callback.
                        Python::attach(|py| {
                            let _ = callback.call1(py, (&name, sql));
                        });
                    }) as QueryObserver
                })
            } else {
                None
            };
            let route = match (spec.page.take(), spec.row.take()) {
                (None, None) => Route::new(method, &spec.path, operation(inbox.clone(), index)),
                (Some(plan), None) => {
                    let run =
                        page::operation(plan, found, names.clone(), inbox.clone(), index, observe)?;
                    Route::new(method, &spec.path, run)
                }
                (None, Some(plan)) => {
                    let run = page::row_operation(
                        plan,
                        found,
                        names.clone(),
                        inbox.clone(),
                        index,
                        observe,
                    )?;
                    Route::new(method, &spec.path, run)
                }
                (Some(_), Some(_)) => {
                    return Err(PyValueError::new_err(format!(
                        "{}: a page and a row",
                        spec.name
                    )));
                }
            };
            let route = route
                .path_params(path_params)
                .query(QuerySchema::new(query_params));
            // A raw route reads its body as bytes, so it has no JSON body type.
            let route = if spec.raw {
                route
            } else {
                route.json_body(body_type)
            };
            let mut route = route
                .request(spec.request)
                .raw_query(spec.raw)
                .essential(spec.essential)
                .keyed(spec.keyed)
                .streams(spec.streams)
                .etag(spec.etag)
                .client(spec.client_type.is_some())
                .tenants(tenants.clone());
            if let Some((unit, max)) = spec.gate {
                route = route.gate(gates.entry(unit).or_insert_with(|| Gate::new(max)).clone());
            }
            if !spec.public {
                route = match &identities {
                    Some(identities) => route.identity_bearer(identities.clone()),
                    None => route.bearer(auth.clone()),
                };
                if let Some(cookie) = &cookie {
                    route = route.cookie(cookie.clone());
                }
                if let Some(roles) = &roles {
                    route = route.roles(roles.clone());
                }
            }
            if let Some(permission) = spec.allow {
                route = route.allow(&permission);
            }
            if let (Some((requests, seconds)), Some(store)) = (spec.rate_spec, &rates) {
                let rate = RouteRate::new(requests, seconds)
                    .ok_or_else(|| PyValueError::new_err(format!("{}: invalid rate", spec.name)))?;
                route = route.caller_rate(rate, store.clone());
            }
            if let Some((minimum, maximum, target_ms)) = spec.adaptive_spec {
                let limit =
                    AdaptiveLimit::new(minimum, maximum, Duration::from_millis(target_ms.into()))
                        .ok_or_else(|| {
                        PyValueError::new_err(format!("{}: invalid adaptive limit", spec.name))
                    })?;
                route = route.adaptive_limit(limit);
            }
            routes.push(route);
            let args = spec
                .sources
                .into_iter()
                .map(|(kind, at)| {
                    let source = match kind.as_str() {
                        "caller" => Some(Source::Caller),
                        "path" => path_args[at].take().map(|arg| Source::Path(at, arg)),
                        "query" => query_args[at].take().map(|arg| Source::Query(at, arg)),
                        "body" => body.take().map(Source::Body),
                        "request" => Some(Source::Request),
                        "client" => spec.client_type.take().map(Source::Client),
                        _ => None,
                    };
                    source.ok_or_else(|| {
                        PyValueError::new_err(format!("{}: bad argument source {kind}", spec.name))
                    })
                })
                .collect::<PyResult<_>>()?;
            handlers.push(Handler {
                name: spec.name,
                call: spec.call,
                args,
                is_async: spec.is_async,
                streams: spec.streams,
                fresh: spec.fresh,
                reply_type: spec.reply_type,
            });
        }
        let app = App::new(routes)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .with_problem_details(problem_details)
            .with_headers(edge_headers(&headers)?);
        let app = match proxies {
            Some((trusted, header)) => app.with_proxies(edge_proxies(&trusted, &header)?),
            None => app,
        };
        let app = match pulse {
            Some(pulse) => app.with_pulse(pulse.0.clone()),
            None => app,
        };
        Ok(Self {
            owner: thread::current().id(),
            inbox: Mutex::new(Some(inbox)),
            handlers,
            people,
            callers: tokens.into_iter().map(|(_, caller)| caller).collect(),
            caller_type,
            public_error,
            on_error,
            on_stopped: Mutex::new(Some(on_stopped)),
            trace_context,
            max_wait,
            encoder: Arc::default(),
            waiting: Mutex::default(),
            ready: Mutex::new(Some((app, limits.build()?))),
            event_loop: Mutex::default(),
            net: Mutex::default(),
            final_stats: OnceLock::new(),
        })
    }

    /// Opens the port and returns its number. `event_loop` runs the handlers.
    #[pyo3(signature = (event_loop, addr, cert, key, seat, *, websocket_origins=None, webtransport_port=None, http_tcp=false, tcp_socket=None, grpc=None, graphql=None))]
    #[allow(clippy::too_many_arguments)] // Python bridge.
    fn start(
        &self,
        py: Python<'_>,
        event_loop: Py<PyAny>,
        addr: &str,
        cert: PathBuf,
        key: PathBuf,
        seat: Option<(Fd, usize, usize)>,
        websocket_origins: Option<Vec<String>>,
        webtransport_port: Option<u16>,
        http_tcp: bool,
        tcp_socket: Option<Fd>,
        grpc: Option<(PyBackedBytes, Vec<GrpcOperationSpec>)>,
        graphql: Option<Bound<'_, PyAny>>,
    ) -> PyResult<(u16, Option<u16>)> {
        self.check_owner()?;
        if (grpc.is_some() || graphql.is_some()) && !http_tcp {
            return Err(PyValueError::new_err("gRPC and GraphQL need HTTP over TCP"));
        }
        let graphql = graphql.as_ref().map(crate::graphql::new).transpose()?;
        let grpc = grpc
            .map(|(descriptor, methods)| {
                GrpcPlan::new(
                    &descriptor,
                    methods.into_iter().map(GrpcMethodSpec::from).collect(),
                )
                .map_err(|error| PyValueError::new_err(error.to_string()))
            })
            .transpose()?;
        if seat.is_some() && (websocket_origins.is_some() || webtransport_port.is_some()) {
            return Err(PyValueError::new_err(
                "WebSocket and WebTransport need one worker",
            ));
        }
        if seat.is_some() && http_tcp != tcp_socket.is_some() {
            return Err(PyValueError::new_err(
                "a worker with HTTP over TCP needs its TCP socket",
            ));
        }
        // SAFETY: as for the UDP socket below. Taken first, so that it is closed
        // when a later step fails.
        let tcp_socket = tcp_socket.map(|fd| unsafe { tcp_from_raw(fd) });
        let listen = match seat {
            None => Listen::On(parse(addr)?),
            Some((fd, index, count)) => {
                let seat = Seat::new(index, count)
                    .ok_or_else(|| PyValueError::new_err("there is no such seat"))?;
                // SAFETY: `own_seat` received this descriptor from the
                // supervisor for this call alone. Nothing else closes it.
                let socket = unsafe { udp_from_raw(fd) };
                Listen::Shared(socket, seat)
            }
        };
        let tls = Tls::from_pem_files(&cert, &key)?;
        let options = PyDict::new(py);
        options.set_item("loop", &event_loop)?;
        options.set_item("eager_start", true)?;
        let event_loop = Loop {
            task_type: py.import("asyncio")?.getattr("Task")?.unbind(),
            task_options: options.unbind(),
            event_loop,
            copy_context: py.import("contextvars")?.getattr("copy_context")?.unbind(),
        };
        let (app, limits) = self
            .ready
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| PyRuntimeError::new_err("this server was already started"))?;
        let http3 = Http3 {
            listen,
            tls,
            limits,
        };
        let (stop, stops) = unbounded_channel();
        let (started, start_result) = mpsc::channel();
        let inbox = self.inbox.lock().unwrap().clone().ok_or_else(not_started)?;
        let thread = std::thread::Builder::new()
            .name("vector2-net".into())
            .spawn(move || {
                net_thread(
                    http3,
                    app,
                    stops,
                    started,
                    &inbox,
                    Upgrades {
                        websocket_origins,
                        webtransport_port,
                        http_tcp,
                        tcp_socket,
                        grpc,
                        graphql,
                    },
                )
            })?;
        let result = py.detach(move || start_result.recv());
        let (port, wt_port, stats, activity) =
            result.map_err(|_| PyRuntimeError::new_err("the network thread died"))??;
        *self.event_loop.lock().unwrap() = Some(Arc::new(event_loop));
        *self.net.lock().unwrap() = Some(Net {
            thread,
            stop,
            stats,
            activity,
        });
        Ok((port, wt_port))
    }

    /// File descriptor that becomes readable when `drain` has work.
    fn fileno(&self) -> PyResult<i32> {
        self.check_owner()?;
        Ok(self
            .inbox
            .lock()
            .unwrap()
            .as_ref()
            .map_or(-1, |inbox| inbox.fd()))
    }

    /// Requests currently queued for Python.
    fn queue_depth(&self) -> PyResult<usize> {
        self.check_owner()?;
        Ok(self
            .inbox
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |inbox| inbox.queue_depth()))
    }

    /// Runs what has arrived. Called by the asyncio loop.
    fn drain(slf: &Bound<'_, Self>) -> PyResult<()> {
        let this = slf.borrow();
        this.check_owner()?;
        let mut result = Ok(());
        let messages = this
            .inbox
            .lock()
            .unwrap()
            .as_ref()
            .map(|inbox| inbox.take(BATCH));
        for message in messages.into_iter().flatten() {
            let outcome = match message {
                Message::Call(job) => Self::begin(slf, &this, job),
                Message::Cancel(id) => this.cancel(slf.py(), id),
                Message::Room(id) => this.has_room(slf.py(), id),
                Message::Stopped(cut_off) => this.stopped(slf.py(), cut_off),
                Message::Failed(handler, reason) => this.failed(slf.py(), handler, reason),
                Message::Changed(handler) => this.changed(slf.py(), handler),
            };
            // Finish the batch first: every message here is one request.
            result = result.and(outcome);
        }
        result
    }

    /// First call drains, second call cuts off what is left.
    fn stop(&self) -> PyResult<()> {
        self.check_owner()?;
        if let Some(net) = &*self.net.lock().unwrap() {
            let _ = net.stop.send(());
        }
        Ok(())
    }

    /// Releases loop references and joins the network on the owning thread.
    fn close(&self, py: Python<'_>) -> PyResult<Option<usize>> {
        self.check_owner()?;
        let net = self.net.lock().unwrap().take();
        let cut_off = net.and_then(|net| {
            let (cut_off, stats) = py.detach(|| net.close());
            let _ = self.final_stats.set(stats);
            cut_off
        });
        let inbox = self.inbox.lock().unwrap().take();
        let ready = self.ready.lock().unwrap().take();
        // Drop Python references outside the locks since finalizers may run.
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap());
        let event_loop = self.event_loop.lock().unwrap().take();
        let on_stopped = self.on_stopped.lock().unwrap().take();
        drop((inbox, ready, waiting, event_loop, on_stopped));
        Ok(cut_off)
    }

    /// Tasks that have not finished yet.
    fn tasks(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        self.check_owner()?;
        let waiting = self.waiting.lock().unwrap();
        Ok(waiting.values().map(|w| w.task.clone_ref(py)).collect())
    }

    /// Current `(open_http3_connections, live_network_tasks)`.
    fn transport_activity(&self) -> PyResult<(usize, usize)> {
        self.check_owner()?;
        Ok(self
            .net
            .lock()
            .unwrap()
            .as_ref()
            .map_or((0, 0), |net| (net.activity)()))
    }

    /// `(in_flight, served, shed, cancelled, refused_connections)`
    fn stats(&self) -> PyResult<Option<StatsTuple>> {
        self.check_owner()?;
        let stats = self
            .final_stats
            .get()
            .copied()
            .or_else(|| self.net.lock().unwrap().as_ref().map(|net| (net.stats)()));
        Ok(stats.map(|s| {
            (
                s.in_flight,
                s.served,
                s.shed,
                s.cancelled,
                s.refused_connections,
            )
        }))
    }
}

impl Server {
    fn check_owner(&self) -> PyResult<()> {
        if self.owner == thread::current().id() {
            Ok(())
        } else {
            Err(PyRuntimeError::new_err(
                "the server must run on its owning thread",
            ))
        }
    }

    fn event_loop(&self) -> PyResult<Arc<Loop>> {
        self.event_loop
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(not_started)
    }

    fn caller<'py>(&self, py: Python<'py>, input: &Input) -> PyResult<Option<Bound<'py, PyAny>>> {
        if let Some(access) = &input.access {
            let fixed = input.caller.and_then(|at| self.people.get(at));
            let (tenant, user) = match (&input.identity, fixed) {
                (Some(identity), _) => (&identity.tenant, &identity.user_id),
                (None, Some((tenant, user))) => (tenant, user),
                (None, None) => return Err(PyRuntimeError::new_err("roles without a caller")),
            };
            let caller_type = self
                .caller_type
                .as_ref()
                .expect("roles need the Caller class");
            let names = access.permissions.iter().map(|name| &**name);
            let all = PyTuple::new(py, names)?;
            // A capped caller keeps the names of its token, to look up roles again.
            let capped = input.identity.as_ref().filter(|id| id.cap.is_some());
            let claimed = match capped {
                Some(identity) => PyTuple::new(py, &identity.permissions)?,
                None => all.get_slice(0, access.claimed),
            };
            let values = (tenant, user, all, claimed, capped.is_some());
            return caller_type
                .bind(py)
                .call_method1(intern!(py, "_with_roles"), values)
                .map(Some);
        }
        if let Some(identity) = &input.identity {
            let caller_type = self
                .caller_type
                .as_ref()
                .expect("OIDC needs the Caller class");
            return caller_type
                .bind(py)
                .call1((
                    identity.tenant.as_str(),
                    identity.user_id.as_str(),
                    PyTuple::new(py, &identity.permissions)?,
                ))
                .map(Some);
        }
        Ok(input
            .caller
            .and_then(|at| self.callers.get(at))
            .map(|caller| caller.bind(py).clone()))
    }

    fn begin(slf: &Bound<'_, Self>, this: &Self, job: Job) -> PyResult<()> {
        let py = slf.py();
        if job.reply.is_closed() {
            return Ok(());
        }
        if !job.essential && job.since.elapsed() > this.max_wait {
            // Under overload it is better to answer some requests in time than
            // all of them too late.
            let _ = job.reply.send(Answer::Full(Error::Busy.into()));
            return Ok(());
        }
        let handler = &this.handlers[job.handler];
        let (id, at) = (job.id, job.handler);
        let trace = job.trace;
        let output = if handler.streams {
            let event_loop = this.event_loop()?;
            let event_loop = event_loop.event_loop.clone_ref(py);
            let sink = Sink::new(
                this.encoder.clone(),
                event_loop,
                job.events,
                job.reply,
                trace.clone(),
            );
            Output::Stream(Py::new(py, sink)?)
        } else {
            Output::Once(job.reply)
        };
        let input = Input {
            caller: job.caller,
            identity: job.identity,
            access: job.access,
            path: job.path,
            args: job.args,
            data: job.data,
            sink: output.clone_sink(py),
            request: job.request,
            client: job.client,
            key: job.key,
        };
        let started = this.with_trace(py, trace.as_ref(), || {
            if handler.fresh {
                let again = Again {
                    server: slf.clone().unbind(),
                    handler: at,
                    input,
                    trace: trace.clone(),
                };
                let again = Bound::new(py, again)?.into_any();
                this.launch(py, handler, vec![again])
            } else {
                this.call(py, handler, &input, trace.as_ref())
            }
        });
        match started {
            Err(e) => this.end(
                py,
                slf,
                Who { id, handler: at },
                Err(e),
                output,
                trace.as_ref(),
            ),
            Ok(Started::Value(value)) => this.end(
                py,
                slf,
                Who { id, handler: at },
                Ok(value),
                output,
                trace.as_ref(),
            ),
            Ok(Started::Task(task)) => {
                this.waiting.lock().unwrap().insert(
                    id,
                    Waiting {
                        task: task.clone().unbind(),
                        handler: at,
                        output,
                        trace,
                    },
                );
                let done = Done {
                    server: slf.clone().unbind(),
                    id,
                };
                task.call_method1(intern!(py, "add_done_callback"), (done,))?;
                Ok(())
            }
        }
    }

    fn with_trace<'py>(
        &self,
        py: Python<'py>,
        trace: Option<&Trace>,
        invoke: impl FnOnce() -> PyResult<Started<'py>>,
    ) -> PyResult<Started<'py>> {
        let (Some(trace), Some(context)) = (trace, self.trace_context.as_ref()) else {
            return invoke();
        };
        let context = context.bind(py);
        let value = Bound::new(py, trace.clone())?;
        let token = context.call_method1(intern!(py, "set"), (value,))?;
        let result = invoke();
        context.call_method1(intern!(py, "reset"), (token,))?;
        result
    }

    /// Runs the handler until it returns or has to wait.
    fn call<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        job: &Input,
        trace: Option<&Trace>,
    ) -> PyResult<Started<'py>> {
        let args = self.args(py, &handler.args, job, trace)?;
        self.launch(py, handler, args)
    }

    /// The arguments of a call, made from the request.
    fn args<'py>(
        &self,
        py: Python<'py>,
        sources: &[Source],
        job: &Input,
        trace: Option<&Trace>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let _span = trace.map(|trace| trace.step(SpanKind::Validation));
        sources
            .iter()
            .map(|source| match source {
                Source::Caller => self
                    .caller(py, job)?
                    .ok_or_else(|| PyRuntimeError::new_err("this route has no caller")),
                Source::Path(at, arg) => arg.build(py, &job.path[*at]),
                Source::Query(at, arg) => arg.build(py, &job.args[*at]),
                Source::Body(builder) => match &job.data {
                    Some(data) => builder.data(py, data),
                    None => Err(PyRuntimeError::new_err("this route has no body")),
                },
                Source::Client(class) => {
                    let ip = job.client.as_ref().map(|ip| ip.to_string());
                    class.bind(py).call1((ip,))
                }
                Source::Request => match &job.request {
                    Some(raw) => reply::request_parts(py, raw),
                    None => Err(PyRuntimeError::new_err("this route has no request")),
                },
            })
            .chain(
                job.sink
                    .iter()
                    .map(|sink| Ok(sink.bind(py).as_any().clone())),
            )
            .collect()
    }

    fn launch<'py>(
        &self,
        py: Python<'py>,
        handler: &Handler,
        args: Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Started<'py>> {
        let event_loop = self.event_loop()?;
        let function = handler.call.bind(py);
        if !handler.is_async {
            // A context of its own, as a Task has. Without it a context
            // variable set here would be visible to later requests.
            let context = event_loop.copy_context.bind(py).call0()?;
            let args = std::iter::once(function.clone()).chain(args);
            let args = PyTuple::new(py, args.collect::<Vec<_>>())?;
            return context
                .call_method1(intern!(py, "run"), args)
                .map(Started::Value);
        }
        let value = function.call1(PyTuple::new(py, args)?)?;
        // A real asyncio Task, so every asyncio library works. An eager start
        // runs it at once. One that never waits never touches the loop.
        let task = event_loop
            .task_type
            .bind(py)
            .call((value,), Some(event_loop.task_options.bind(py)))?;
        if task.call_method0(intern!(py, "done"))?.is_truthy()? {
            return task.call_method0(intern!(py, "result")).map(Started::Value);
        }
        Ok(Started::Task(task))
    }

    /// A task that had to wait has ended.
    fn finished(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        id: u64,
        task: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let Some(waiting) = self.waiting.lock().unwrap().remove(&id) else {
            return Ok(());
        };
        let who = Who {
            id,
            handler: waiting.handler,
        };
        let result = task.call_method0(intern!(py, "result"));
        self.end(
            py,
            server,
            who,
            result,
            waiting.output,
            waiting.trace.as_ref(),
        )
    }

    fn end(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        result: PyResult<Bound<'_, PyAny>>,
        output: Output,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let handler = &self.handlers[who.handler];
        match (result, output) {
            (Ok(value), Output::Once(reply)) => self.succeed(py, server, who, &value, reply, trace),
            (Err(e), Output::Once(reply)) => self.fail(py, handler, e, reply),
            (Ok(_), Output::Stream(sink)) => {
                sink.borrow(py).finish();
                Ok(())
            }
            (Err(e), Output::Stream(sink)) => {
                let sink = sink.borrow(py);
                // Before the first item a failure is an ordinary answer.
                if let Some(reply) = sink.unopened() {
                    return self.fail(py, handler, e, reply);
                }
                sink.break_off();
                if e.is_instance(py, &cancelled_error(py)?) {
                    return Ok(());
                }
                self.report(py, handler, e)
            }
        }
    }

    fn succeed(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        value: &Bound<'_, PyAny>,
        reply: oneshot::Sender<Answer>,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let handler = &self.handlers[who.handler];
        let result = {
            let _span = trace.map(|trace| trace.step(SpanKind::Serialization));
            // Only an operation that may return a `Reply` checks for one.
            let typed = match &handler.reply_type {
                Some(class) => value.is_instance(class.bind(py))?,
                None => false,
            };
            if typed {
                reply::response(py, &self.encoder, value)
            } else {
                self.encoder
                    .encode(value)
                    .map(|json| reply::Built::Full(Response::json(json)))
            }
        };
        match result {
            Ok(reply::Built::Full(response)) => {
                // Fails when the client has left in the meantime.
                let _ = reply.send(Answer::Full(response));
                Ok(())
            }
            Ok(reply::Built::Stream(head, body)) => {
                self.stream(py, server, who, (head, body), reply, trace)
            }
            Err(e) => self.fail(py, handler, e, reply),
        }
    }

    /// A `Reply` whose body is an async iterable. Its bytes go to a sink, which
    /// a task pumps. The task is waited for like a handler's task, so a client
    /// that leaves cancels it, and the producer's `finally` runs.
    fn stream(
        &self,
        py: Python<'_>,
        server: &Bound<'_, Server>,
        who: Who,
        (head, body): (Response, Py<PyAny>),
        reply: oneshot::Sender<Answer>,
        trace: Option<&Trace>,
    ) -> PyResult<()> {
        let event_loop = self.event_loop()?;
        let sink = Sink::new(
            self.encoder.clone(),
            event_loop.event_loop.clone_ref(py),
            false,
            reply,
            trace.cloned(),
        )
        .raw(head);
        let sink = Py::new(py, sink)?;
        let pump = py
            .import(intern!(py, "vector2.core.reply"))?
            .getattr(intern!(py, "pump"))?
            .call1((body, sink.clone_ref(py)))?;
        let task = event_loop
            .event_loop
            .bind(py)
            .call_method1(intern!(py, "create_task"), (pump,))?;
        let done = Done {
            server: server.clone().unbind(),
            id: who.id,
        };
        task.call_method1(intern!(py, "add_done_callback"), (done,))?;
        self.waiting.lock().unwrap().insert(
            who.id,
            Waiting {
                task: task.unbind(),
                handler: who.handler,
                output: Output::Stream(sink),
                trace: trace.cloned(),
            },
        );
        Ok(())
    }

    fn fail(
        &self,
        py: Python<'_>,
        handler: &Handler,
        error: PyErr,
        reply: oneshot::Sender<Answer>,
    ) -> PyResult<()> {
        if reply.is_closed() && error.is_instance(py, &cancelled_error(py)?) {
            // The client left, so the cancelled task is the expected end.
            return Ok(());
        }
        if error.is_instance(py, self.public_error.bind(py)) {
            let value = error.value(py);
            let status: u16 = value.getattr(intern!(py, "status"))?.extract()?;
            let code: String = value.getattr(intern!(py, "code"))?.extract()?;
            let status =
                StatusCode::from_u16(status).map_err(|e| PyValueError::new_err(e.to_string()))?;
            let message = value.str()?;
            let response = error_response(status, &code, &message.to_string_lossy(), &[]);
            let _ = reply.send(Answer::Full(response));
            return Ok(());
        }
        let _ = reply.send(Answer::Full(Error::Internal.into()));
        self.report(py, handler, error)
    }

    /// Something for the log, not for the client.
    fn report(&self, py: Python<'_>, handler: &Handler, error: PyErr) -> PyResult<()> {
        if error.is_instance_of::<PyKeyboardInterrupt>(py)
            || error.is_instance_of::<PySystemExit>(py)
        {
            return Err(error);
        }
        self.on_error
            .call1(py, (handler.name.as_str(), error.into_value(py)))?;
        Ok(())
    }

    fn cancel(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        // Not borrowed during the call, because it can run Python code.
        let task = self
            .waiting
            .lock()
            .unwrap()
            .get(&id)
            .map(|waiting| waiting.task.clone_ref(py));
        if let Some(task) = task {
            task.call_method0(py, intern!(py, "cancel"))?;
        }
        Ok(())
    }

    fn has_room(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        let waiting = self.waiting.lock().unwrap();
        let sink = waiting.get(&id).and_then(|w| w.output.clone_sink(py));
        drop(waiting);
        sink.map_or(Ok(()), |sink| sink.borrow(py).has_room(py))
    }

    /// Something in the engine went wrong, and the client got a 500 or 503.
    /// A row route wrote its table. Its `call` clears the cache of the
    /// table; a failure there goes to the log, as one of a handler.
    fn changed(&self, py: Python<'_>, handler: usize) -> PyResult<()> {
        let handler = &self.handlers[handler];
        match handler.call.call0(py) {
            Ok(_) => Ok(()),
            Err(error) => self.report(py, handler, error),
        }
    }

    fn failed(&self, py: Python<'_>, handler: usize, reason: String) -> PyResult<()> {
        let error = PyRuntimeError::new_err(reason);
        self.on_error.call1(
            py,
            (self.handlers[handler].name.as_str(), error.into_value(py)),
        )?;
        Ok(())
    }

    fn stopped(&self, py: Python<'_>, cut_off: usize) -> PyResult<()> {
        let on_stopped = self.on_stopped.lock().unwrap().take();
        if let Some(on_stopped) = on_stopped {
            on_stopped.call1(py, (cut_off,))?;
        }
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Closing the channel stops the network thread. It never needs the
        // GIL, so waiting for it here cannot deadlock.
        if let Some(net) = self.net.get_mut().unwrap().take() {
            net.close();
        }
    }
}

/// The arguments of one call.
struct Input {
    caller: Option<usize>,
    identity: Option<Box<Identity>>,
    access: Option<Box<Access>>,
    path: Vec<Value>,
    args: Vec<Value>,
    data: Option<Data>,
    sink: Option<Py<Sink>>,
    request: Option<Box<RawRequest>>,
    client: Option<Box<std::net::IpAddr>>,
    /// The idempotency key, the current digest and the legacy digest of the request.
    key: Option<(Box<str>, Box<str>, Box<str>)>,
}

/// Makes the arguments of one request again, as the client sent them, for a
/// handler that may run more than once, such as a command that is retried.
#[pyclass(module = "vector2._native")]
struct Again {
    server: Py<Server>,
    handler: usize,
    input: Input,
    trace: Option<Trace>,
}

#[pymethods]
impl Again {
    fn __call__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        self.after(py, 0)
    }

    /// The arguments without the first `skip` ones, which are not made.
    fn after<'py>(&self, py: Python<'py>, skip: usize) -> PyResult<Bound<'py, PyTuple>> {
        let server = self.server.borrow(py);
        server.check_owner()?;
        let sources = server.handlers[self.handler].args.get(skip..);
        let args = server.args(
            py,
            sources.unwrap_or_default(),
            &self.input,
            self.trace.as_ref(),
        )?;
        PyTuple::new(py, args)
    }

    /// The request parts alone, as a `request` argument has them.
    fn request<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.server.borrow(py).check_owner()?;
        match &self.input.request {
            Some(raw) => reply::request_parts(py, raw),
            None => Err(PyRuntimeError::new_err("this route has no request")),
        }
    }

    /// The `Caller` of the request, or None on a public route.
    #[getter]
    fn caller<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let server = self.server.borrow(py);
        server.check_owner()?;
        server.caller(py, &self.input)
    }

    /// `(key, digest, legacy_digest)` when the client sent an `Idempotency-Key`.
    #[getter]
    fn key(&self) -> Option<(&str, &str, &str)> {
        self.input
            .key
            .as_ref()
            .map(|(key, digest, legacy)| (&**key, &**digest, &**legacy))
    }
}

fn not_started() -> PyErr {
    PyRuntimeError::new_err("the server has not started")
}

enum Started<'py> {
    Value(Bound<'py, PyAny>),
    Task(Bound<'py, PyAny>),
}

/// Done callback of a waiting task.
#[pyclass]
struct Done {
    server: Py<Server>,
    id: u64,
}

#[pymethods]
impl Done {
    fn __call__(&self, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = task.py();
        let server = self.server.borrow(py);
        server.check_owner()?;
        server.finished(py, self.server.bind(py), self.id, task)
    }
}

/// The parameters for the engine, and how to build each argument.
type Compiled = (Vec<Param>, Vec<Option<Argument>>);

fn edge_headers(pairs: &[(String, String)]) -> PyResult<Vec<(HeaderName, HeaderValue)>> {
    pairs
        .iter()
        .map(|(name, value)| {
            response_header(name, value)
                .map_err(|problem| PyValueError::new_err(format!("header {name} {problem}")))
        })
        .collect()
}

fn edge_proxies(trusted: &[String], header: &str) -> PyResult<Proxies> {
    let networks = trusted
        .iter()
        .map(|text| Network::parse(text))
        .collect::<Option<_>>();
    networks
        .and_then(|networks| Proxies::new(networks, header))
        .ok_or_else(|| PyValueError::new_err("check the networks and header of [proxy]"))
}

fn build(params: Vec<ParameterSpec<'_>>) -> PyResult<Compiled> {
    let built = params.into_iter().map(ParameterSpec::build);
    let built = built.collect::<PyResult<Vec<_>>>()?;
    Ok(built.into_iter().map(|(p, arg)| (p, Some(arg))).unzip())
}

type StatsReader = Arc<dyn Fn() -> Stats + Send + Sync>;
type ActivityReader = Box<dyn Fn() -> (usize, usize) + Send + Sync>;
type StatsTuple = (usize, u64, u64, u64, u64);

fn parse(addr: &str) -> PyResult<SocketAddr> {
    addr.parse()
        .map_err(|_| PyValueError::new_err(format!("{addr} is not an IP address and port")))
}

/// Opens one socket per worker on the same port. The caller owns them.
#[pyfunction]
pub(crate) fn open_group(addr: &str, count: usize) -> PyResult<Vec<Fd>> {
    let sockets = v2_transport::open_group(parse(addr)?, count)?;
    Ok(sockets.into_iter().map(udp_into_raw).collect())
}

/// Opens one listening TCP socket per worker on the same port. The caller owns them.
#[pyfunction]
pub(crate) fn open_tcp_group(addr: &str, count: usize) -> PyResult<Vec<Fd>> {
    let sockets = v2_transport::open_tcp_group(parse(addr)?, count)?;
    Ok(sockets.into_iter().map(tcp_into_raw).collect())
}

/// Creates empty, inherited caller-rate shards for a Linux worker group.
#[pyfunction]
pub(crate) fn open_route_rates() -> PyResult<Vec<Fd>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::IntoRawFd;
        Ok(v2_transport::shared_rates::create()?
            .into_iter()
            .map(IntoRawFd::into_raw_fd)
            .collect())
    }
    #[cfg(not(target_os = "linux"))]
    Err(PyValueError::new_err("Shared caller rates need Linux"))
}

/// This process gets SIGTERM when its parent ends, however that happens.
/// Only Linux can do that. Elsewhere the parent must stop its workers itself.
#[cfg(target_os = "linux")]
#[pyfunction]
pub(crate) fn end_with_parent() -> PyResult<()> {
    set_parent_process_death_signal(Some(Signal::TERM)).map_err(|e| std::io::Error::from(e).into())
}

#[cfg(not(target_os = "linux"))]
#[pyfunction]
pub(crate) fn end_with_parent() -> PyResult<()> {
    Ok(())
}

struct Upgrades {
    websocket_origins: Option<Vec<String>>,
    webtransport_port: Option<u16>,
    http_tcp: bool,
    /// The listening socket of this worker, when several share the port.
    tcp_socket: Option<std::net::TcpListener>,
    grpc: Option<GrpcPlan>,
    graphql: Option<GraphqlPlan>,
}

type NetStarted = mpsc::Sender<std::io::Result<(u16, Option<u16>, StatsReader, ActivityReader)>>;

fn net_thread(
    http3: Http3,
    app: App,
    mut stops: UnboundedReceiver<()>,
    started: NetStarted,
    inbox: &Arc<Inbox>,
    upgrades: Upgrades,
) -> Option<usize> {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = started.send(Err(e));
            return None;
        }
    };
    let metrics_owner = Arc::new(runtime.metrics());
    let metrics = Arc::downgrade(&metrics_owner);
    runtime.spawn(inbox.clone().announce());
    let cut_off = runtime.block_on(async {
        let app = Arc::new(app);
        let tcp = upgrades.http_tcp || upgrades.websocket_origins.is_some();
        let port = match upgrades.tcp_socket {
            Some(socket) => TcpPort::Shared(socket),
            None if tcp => TcpPort::Same,
            None => TcpPort::Off,
        };
        let extras = tcp || upgrades.webtransport_port.is_some();
        let extra = extras.then(|| (http3.tls.clone_identity(), http3.limits.clone()));
        let (running, listener) = match serve_both(http3, app.clone(), port).await {
            Ok(both) => both,
            Err(e) => {
                let _ = started.send(Err(e));
                return None;
            }
        };
        let mut sockets = None;
        let mut webtransport = None;
        if let Some((tls, limits)) = extra {
            let sessions = Arc::new(Sessions::default());
            let origins = upgrades.websocket_origins.clone().unwrap_or_default();
            if let Some(listener) = listener {
                match TcpServer::serve_on(
                    listener,
                    tls.clone_identity(),
                    limits.clone(),
                    app.clone(),
                    sessions.clone(),
                    TcpOptions {
                        http: upgrades.http_tcp,
                        websocket_origins: upgrades.websocket_origins,
                        grpc: upgrades.grpc,
                        graphql: upgrades.graphql,
                    },
                ) {
                    Ok(listener) => sockets = Some(listener),
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return None;
                    }
                }
            }
            if let Some(port) = upgrades.webtransport_port {
                let address = std::net::SocketAddr::new(running.addr().ip(), port);
                match WebTransport::serve(address, tls, limits, app, sessions, origins) {
                    Ok(listener) => webtransport = Some(listener),
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return None;
                    }
                }
            }
        }
        let wt_port = webtransport.as_ref().map(|listener| listener.addr().port());
        let http3_stats = running.stats_reader();
        let stats: StatsReader = if let Some(tcp) = &sockets {
            let tcp_stats = tcp.stats_reader();
            Arc::new(move || {
                let h3 = http3_stats();
                let tcp = tcp_stats();
                Stats {
                    in_flight: h3.in_flight + tcp.in_flight,
                    served: h3.served + tcp.served,
                    shed: h3.shed + tcp.shed,
                    cancelled: h3.cancelled + tcp.cancelled,
                    refused_connections: h3.refused_connections + tcp.refused_connections,
                }
            })
        } else {
            http3_stats
        };
        let open_connections = running.open_connections_reader();
        let activity: ActivityReader = Box::new(move || {
            let tasks = metrics
                .upgrade()
                .map_or(0, |metrics| metrics.num_alive_tasks());
            (open_connections(), tasks)
        });
        let _ = started.send(Ok((running.addr().port(), wt_port, stats, activity)));
        let mut open = true;
        let mut listeners = Listeners::new(running, sockets);
        loop {
            tokio::select! {
                report = listeners.finished() => {
                    return Some(report.map_or(0, |report| report.cut_off));
                }
                stop = stops.recv(), if open => {
                    open = stop.is_some();
                    drop(webtransport.take());
                    listeners.stop();
                }
            }
        }
    });
    // Dropping the runtime drops every request that is left, which queues
    // its cancel message before the final one.
    drop(metrics_owner);
    drop(runtime);
    if let Some(cut_off) = cut_off {
        inbox.push(Message::Stopped(cut_off));
    }
    cut_off
}

fn cancelled_error(py: Python<'_>) -> PyResult<Bound<'_, PyAny>> {
    py.import(intern!(py, "asyncio"))?
        .getattr(intern!(py, "CancelledError"))
}
