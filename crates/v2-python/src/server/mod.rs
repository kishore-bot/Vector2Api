//! Runs the HTTP/3 server on its own thread and Python handlers on the
//! asyncio thread.

mod again;
mod auth;
mod calls;
mod net;
mod output;
mod results;
mod sockets;
mod specs;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use pyo3::types::{PyDict, PyTuple};
use tokio::sync::mpsc::unbounded_channel;
use v2_core::route_limits::{AdaptiveLimit, RouteRate, local_rates};
use v2_core::{
    App, Caller, CookieLogin, Gate, IdentityAuthenticator, MAX_PERMISSIONS, QuerySchema, Route,
    StaticTokens, TenantLimits, Tenants, response_header, valid_permission,
};
use v2_db::QueryObserver;
use v2_transport::{GrpcMethodSpec, GrpcPlan, Http3, Limits, Listen, Seat, Stats, Tls};

use self::auth::FixedAuth;
use self::net::{Net, Upgrades, net_thread};
use self::output::{Loop, Waiting};
use self::sockets::parse;
pub(crate) use self::sockets::{end_with_parent, open_group, open_route_rates, open_tcp_group};
use self::specs::{
    GrpcOperationSpec, LimitsSpec, OperationSpec, Source, build, edge_headers, edge_proxies,
};
use crate::access::RoleTable;
use crate::database::Database;
use crate::encode::Encoder;
use crate::inbox::{Inbox, Message, operation};
use crate::login::ApiKeys;
use crate::oidc::Oidc;
use crate::page;
use crate::pulse::Pulse;
use crate::schema::compile;
use crate::wake::{Fd, tcp_from_raw, udp_from_raw};

/// Requests started per turn of the asyncio loop.
const BATCH: usize = 32;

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

impl Drop for Server {
    fn drop(&mut self) {
        // Closing the channel stops the network thread. It never needs the
        // GIL, so waiting for it here cannot deadlock.
        if let Some(net) = self.net.get_mut().unwrap().take() {
            net.close();
        }
    }
}

fn not_started() -> PyErr {
    PyRuntimeError::new_err("the server has not started")
}

type StatsTuple = (usize, u64, u64, u64, u64);
