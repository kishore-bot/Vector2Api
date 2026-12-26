//! `vector2-server`: serves the parts of an app that need no Python, from the
//! manifest of `vector build --native`, with no interpreter in the process.
//!
//! The routes, checks, auth, tenant limits, pages and row routes are the engine's own
//! (`v2-core`, `v2-db`, `v2-transport`). Only the wiring that `server.rs` of
//! `v2-python` does from Python objects is done here from the manifest.

// The token verifier of the Python-hosted server, compiled here as well so
// both check tokens with the same code. It has no Python in it.
#[path = "../../v2-python/src/jwt.rs"]
mod jwt;

pub mod fetch;
pub mod manifest;
pub mod oidc;
pub mod page;
pub mod row;
pub mod shape;
pub mod tokens;
pub mod vault;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use http::{Method, StatusCode};
use tokio::runtime::Handle;
use v2_core::error::error_response;
use v2_core::route_limits::{AdaptiveLimit, RateStore, RouteRate, local_rates};
use v2_core::{
    App, Gate, Network, Param, Proxies, QuerySchema, Reply, Route, TenantLimits, Tenants, Value,
    response_header,
};
use v2_db::row::Failed;
use v2_db::{Pool, Settings, Tls};

use crate::manifest::{Database, Limits, Manifest, RouteSpec, Server};
use crate::oidc::Oidc;
use crate::tokens::DigestTokens;

/// How callers prove who they are.
pub enum Bearers {
    /// Every route is public.
    None,
    /// Dev tokens, and the name of each tenant number.
    Fixed(Arc<DigestTokens>, Arc<[Box<str>]>),
    Identity(Arc<Oidc>),
}

/// The routes that need Python, and the other parts this server does not
/// run, as lines for the person. Empty when the app is fully native.
pub fn not_native(manifest: &Manifest) -> Vec<String> {
    let routes = manifest.routes.iter().filter(|r| !r.is_native()).map(|r| {
        let reason = r.reason.as_deref().unwrap_or("it runs Python");
        format!("{} {} ({}): {reason}", r.method, r.path, r.name)
    });
    let parts = manifest
        .missing
        .iter()
        .map(|m| format!("{}: {}", m.part, m.reason));
    routes.chain(parts).collect()
}

/// Settings of the database. `password` comes from the vault.
pub fn database_settings(
    spec: &Database,
    folder: &Path,
    password: Option<String>,
) -> Result<Settings, String> {
    let seconds = |name: &str, value: f64| {
        Duration::try_from_secs_f64(value).map_err(|_| format!("database.{name} must be 0 or more"))
    };
    Ok(Settings {
        host: spec.host.clone(),
        port: spec.port,
        database: spec.name.clone(),
        user: spec.user.clone(),
        password,
        tls: match &spec.ca {
            _ if !spec.tls => Tls::Off,
            Some(path) => Tls::Ca(folder.join(path)),
            None => Tls::Auto,
        },
        size: spec.pool,
        wait: seconds("wait", spec.wait)?,
        statement: seconds("statement_timeout", spec.statement_timeout)?,
    })
}

/// The ranges of `vector2.Limits` in the Python settings: counts and sizes are
/// at least 1, and a `tenant_rate` is above 0. Times are checked by `limits`.
fn check_counts(spec: &Limits) -> Result<(), String> {
    let counts = [
        ("max_connections", Some(spec.max_connections as u64)),
        ("tcp_connections", Some(spec.tcp_connections as u64)),
        (
            "tcp_connections_per_address",
            Some(spec.tcp_connections_per_address as u64),
        ),
        (
            "max_streams_per_connection",
            Some(u64::from(spec.max_streams_per_connection)),
        ),
        ("max_inflight", Some(spec.max_inflight as u64)),
        ("max_live", Some(spec.max_live as u64)),
        ("max_memory", spec.max_memory),
        ("tenant_inflight", spec.tenant_inflight.map(|n| n as u64)),
        ("tenant_burst", Some(u64::from(spec.tenant_burst))),
        ("max_header_bytes", Some(spec.max_header_bytes)),
        ("max_body_bytes", Some(spec.max_body_bytes as u64)),
    ];
    for (name, value) in counts {
        if value == Some(0) {
            return Err(format!("Limits.{name} cannot be 0"));
        }
    }
    match spec.tenant_rate {
        Some(rate) if rate.is_nan() || rate <= 0.0 => {
            Err(format!("Limits.tenant_rate cannot be {rate}"))
        }
        _ => Ok(()),
    }
}

/// `vector2.Limits` for the transport.
pub fn limits(spec: &Limits) -> Result<v2_transport::Limits, String> {
    check_counts(spec)?;
    let seconds = |name: &str, value: f64| {
        Duration::try_from_secs_f64(value).map_err(|_| format!("Limits.{name} must be 0 or more"))
    };
    Ok(v2_transport::Limits {
        max_connections: spec.max_connections,
        tcp_connections: spec.tcp_connections,
        tcp_connections_per_address: spec.tcp_connections_per_address,
        max_streams_per_connection: spec.max_streams_per_connection,
        max_inflight: spec.max_inflight,
        max_live: spec.max_live,
        max_memory: spec.max_memory,
        max_header_bytes: spec.max_header_bytes,
        max_body_bytes: spec.max_body_bytes,
        handshake_timeout: seconds("handshake_timeout", spec.handshake_timeout)?,
        idle_timeout: seconds("idle_timeout", spec.idle_timeout)?,
        request_deadline: seconds("request_deadline", spec.request_deadline)?,
        write_timeout: seconds("write_timeout", spec.write_timeout)?,
        drain: seconds("drain", spec.drain)?,
    })
}

/// The application, route for route in the order of the manifest. A page or
/// a row route needs `database`, the pool and the runtime of its thread. A route that
/// needs Python answers 501, and is only built when the caller allowed it.
///
/// # Errors
/// A manifest whose parts do not fit together.
pub fn app(
    manifest: &Manifest,
    bearers: &Bearers,
    database: Option<(&Pool, &Handle)>,
) -> Result<App, String> {
    let per_tenant = TenantLimits {
        inflight: manifest.limits.tenant_inflight,
        rate: manifest
            .limits
            .tenant_rate
            .map(|rate| (rate, manifest.limits.tenant_burst)),
    };
    let (tenants, names) = match bearers {
        Bearers::Fixed(_, names) => (Tenants::new(names.len(), per_tenant), names.clone()),
        Bearers::Identity(_) => (Tenants::dynamic(per_tenant), Arc::from([])),
        Bearers::None => (Tenants::new(0, per_tenant), Arc::from([])),
    };
    let tenants = Arc::new(tenants);
    let rates = manifest
        .routes
        .iter()
        .any(|route| route.is_native() && route.rate.is_some())
        .then(local_rates);
    let mut gates = HashMap::new();
    let mut routes = Vec::with_capacity(manifest.routes.len());
    for spec in &manifest.routes {
        let method = Method::from_bytes(spec.method.as_bytes())
            .map_err(|e| format!("{}: {e}", spec.name))?;
        let found = || {
            database.ok_or_else(|| {
                format!(
                    "{} runs in the database, so the manifest needs [database]",
                    spec.name
                )
            })
        };
        if let Some(fixed) = &spec.fixed {
            if spec.page.is_some() || spec.row.is_some() || !spec.public {
                return Err(format!("{} has a fixed answer and more", spec.name));
            }
            let headers = fixed
                .headers
                .iter()
                .map(|(name, value)| {
                    response_header(name, value)
                        .map_err(|problem| format!("{}: header {name} {problem}", spec.name))
                })
                .collect::<Result<_, String>>()?;
            let body = bytes::Bytes::from(fixed.body.clone().into_bytes());
            let route = Route::fixed(method, &spec.path, headers, body).essential(spec.essential);
            routes.push(with_route_limits(route, spec, rates.as_ref())?);
            continue;
        }
        let route = match (&spec.page, &spec.row) {
            (Some(_), Some(_)) => return Err(format!("{} is a page and a row", spec.name)),
            (None, Some(row)) => {
                let (pool, runtime) = found()?;
                let fail = |e: String| format!("{}: {e}", spec.name);
                let built = row::build(row).map_err(fail)?;
                let path = if built.kind() == v2_db::row::Kind::Create {
                    vec![]
                } else {
                    vec![Param::new(
                        &row.key.name,
                        shape::shape(&row.key.shape).map_err(fail)?,
                    )]
                };
                let query = row
                    .query
                    .iter()
                    .map(|param| Ok(Param::new(&param.name, shape::shape(&param.shape)?)))
                    .collect::<Result<Vec<_>, String>>()
                    .map_err(fail)?;
                let body = row
                    .body
                    .as_ref()
                    .map(shape::shape)
                    .transpose()
                    .map_err(fail)?;
                let name: Arc<str> = spec.name.as_str().into();
                let failed: Failed = Arc::new(move |error| eprintln!("{name} failed: {error}"));
                // This server has no cache of tables to clear after a write.
                let run = v2_db::row::operation(
                    built,
                    pool.clone(),
                    runtime.clone(),
                    names.clone(),
                    failed,
                    None,
                );
                Route::new(method, &spec.path, run)
                    .path_params(path)
                    .query(QuerySchema::new(query))
                    .json_body(body)
            }
            (Some(page), None) => {
                let (pool, runtime) = found()?;
                let built = page::build(page).map_err(|e| format!("{}: {e}", spec.name))?;
                let query = page
                    .query
                    .iter()
                    .map(|param| {
                        let ty = shape::shape(&param.shape)?;
                        let made = Param::new(&param.name, ty);
                        // A sent value is never null, so null stands for the default.
                        Ok(if param.optional {
                            made.or(Value::Null)
                        } else {
                            made
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()
                    .map_err(|e| format!("{}: {e}", spec.name))?;
                let run = page::operation(
                    built,
                    pool.clone(),
                    runtime.clone(),
                    names.clone(),
                    spec.name.as_str().into(),
                );
                Route::new(method, &spec.path, run)
                    .query(QuerySchema::new(query))
                    .json_body(None)
            }
            (None, None) => python_route(spec, method),
        };
        let mut route = route.essential(spec.essential).tenants(tenants.clone());
        if let Some((unit, max)) = spec.gate {
            route = route.gate(gates.entry(unit).or_insert_with(|| Gate::new(max)).clone());
        }
        if !spec.public {
            route = match bearers {
                Bearers::Fixed(tokens, _) => route.bearer(tokens.clone()),
                Bearers::Identity(verifier) => route.identity_bearer(verifier.clone()),
                Bearers::None => {
                    return Err(format!(
                        "{} needs a known caller, but there is no auth",
                        spec.name
                    ));
                }
            };
        }
        if let Some(permission) = &spec.allow {
            route = route.allow(permission);
        }
        route = route.etag(spec.etag);
        if spec.is_native() {
            route = with_route_limits(route, spec, rates.as_ref())?;
        }
        routes.push(route);
    }
    let app = App::new(routes).map_err(|e| e.to_string())?;
    with_edge(
        app.with_problem_details(manifest.server.problem_details),
        &manifest.server,
    )
}

/// The headers of every answer and the trusted proxies.
fn with_edge(app: App, server: &Server) -> Result<App, String> {
    let headers = server
        .headers
        .iter()
        .map(|(name, value)| {
            response_header(name, value).map_err(|problem| format!("header {name} {problem}"))
        })
        .collect::<Result<_, _>>()?;
    let app = app.with_headers(headers);
    let Some((trusted, header)) = &server.proxies else {
        return Ok(app);
    };
    let networks: Option<Vec<_>> = trusted.iter().map(|text| Network::parse(text)).collect();
    networks
        .and_then(|networks| Proxies::new(networks, header))
        .map(|proxies| app.with_proxies(proxies))
        .ok_or_else(|| "check the networks and header of the proxies".to_owned())
}

fn with_route_limits(
    mut route: Route,
    spec: &RouteSpec,
    store: Option<&Arc<dyn RateStore>>,
) -> Result<Route, String> {
    if let (Some((requests, seconds)), Some(store)) = (spec.rate, store) {
        let rate = RouteRate::new(requests, seconds)
            .ok_or_else(|| format!("{}: invalid route rate", spec.name))?;
        route = route.caller_rate(rate, store.clone());
    }
    if let Some((minimum, maximum, target_ms)) = spec.adaptive {
        let limit = AdaptiveLimit::new(minimum, maximum, Duration::from_millis(target_ms.into()))
            .ok_or_else(|| format!("{}: invalid adaptive limit", spec.name))?;
        route = route.adaptive_limit(limit);
    }
    Ok(route)
}

/// A route that needs Python: 501, after the same auth as its real route.
/// Its query string is not checked, so the answer says what is missing
/// instead of naming a parameter.
fn python_route(spec: &RouteSpec, method: Method) -> Route {
    let message: Arc<str> = format!(
        "{} needs Python, and this server runs only the native parts of the app",
        spec.name
    )
    .into();
    Route::new(method, &spec.path, move |_, _| {
        Reply::Now(error_response(
            StatusCode::NOT_IMPLEMENTED,
            "E_NOT_NATIVE",
            &message,
            &[],
        ))
    })
    .raw_query(true)
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use http::HeaderMap;
    use v2_core::{Head, Service};

    use super::*;
    use crate::manifest::{FORMAT, VERSION, sha256_hex};

    fn manifest(routes: &str) -> Manifest {
        let body = format!(
            r#"{{"app":"app.py","flavor":"dev",
            "server":{{"host":"127.0.0.1","port":0,"cert":null,"key":null}},
            "limits":{{"max_connections":10,"max_streams_per_connection":10,"max_inflight":10,
                "max_memory":null,"tenant_inflight":null,"tenant_rate":null,"tenant_burst":20,
                "max_header_bytes":16384,"max_body_bytes":1024,"handshake_timeout":10,
                "idle_timeout":30,"request_deadline":30,"write_timeout":10,"drain":10}},
            "auth":{{"kind":"tokens","tokens":[{{"sha256":"{}","tenant":"blue","permissions":["orders.write"]}}]}},
            "database":null,"routes":[{routes}],
            "missing":[{{"part":"jobs","reason":"jobs run in Python"}}],"warnings":[]}}"#,
            sha256_hex(b"blue")
        );
        let file = format!(
            "{FORMAT} {VERSION} sha256:{}\n{body}",
            sha256_hex(body.as_bytes())
        );
        Manifest::parse(file.as_bytes()).unwrap()
    }

    const PYTHON: &str = r#"{"name":"Orders.create","method":"POST","path":"/orders/{id}",
        "public":false,"allow":"orders.write","essential":false,"gate":null,"page":null,
        "row":null,"reason":"a @command runs a Python handler"}"#;

    fn bearers(manifest: &Manifest) -> Bearers {
        let Some(manifest::Auth::Tokens { tokens }) = &manifest.auth else {
            panic!("tokens")
        };
        let (tokens, names) = DigestTokens::new(tokens).unwrap();
        Bearers::Fixed(Arc::new(tokens), names.into())
    }

    fn status(
        app: &App,
        method: &Method,
        path: &str,
        query: &str,
        token: Option<&str>,
    ) -> (u16, Bytes) {
        let mut headers = HeaderMap::new();
        if let Some(token) = token {
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        let head = Head {
            method,
            path,
            query,
            headers: &headers,
            peer: None,
        };
        let response = match app.admit(&head) {
            Err(response) => response,
            Ok(call) => match app.run(call, Bytes::new()) {
                Reply::Now(response) => response,
                Reply::Later(_) => panic!("a Python route answers at once"),
            },
        };
        (response.status.as_u16(), response.body)
    }

    #[test]
    fn lists_what_is_not_native() {
        let found = not_native(&manifest(PYTHON));
        assert_eq!(
            found,
            vec![
                "POST /orders/{id} (Orders.create): a @command runs a Python handler".to_owned(),
                "jobs: jobs run in Python".to_owned(),
            ]
        );
    }

    #[test]
    fn python_routes_answer_501_after_auth() {
        let manifest = manifest(PYTHON);
        let app = app(&manifest, &bearers(&manifest), None).unwrap();
        let post = Method::POST;
        let (code, body) = status(&app, &post, "/orders/7", "x=1&y", Some("blue"));
        assert_eq!(code, 501);
        assert_eq!(
            &body[..],
            br#"{"error":{"code":"E_NOT_NATIVE","message":"Orders.create needs Python, and this server runs only the native parts of the app"}}"#
        );
        assert_eq!(status(&app, &post, "/orders/7", "", None).0, 401);
        assert_eq!(status(&app, &post, "/orders/7", "", Some("red")).0, 401);
        assert_eq!(
            status(&app, &Method::GET, "/orders/7", "", Some("blue")).0,
            405
        );
        assert_eq!(status(&app, &post, "/nothing", "", Some("blue")).0, 404);
    }

    #[test]
    fn a_501_comes_after_the_permission_and_says_no_more() {
        let post = Method::POST;
        let audit = manifest(&PYTHON.replace("orders.write", "orders.audit"));
        let refusing = app(&audit, &bearers(&audit), None).unwrap();
        assert_eq!(status(&refusing, &post, "/orders/7", "", None).0, 401);
        let (code, body) = status(&refusing, &post, "/orders/7", "", Some("blue"));
        assert_eq!(code, 403);
        assert!(!String::from_utf8_lossy(&body).contains("Orders.create"));
        // With the permission: 501, without the reason from the manifest.
        let write = manifest(PYTHON);
        let serving = app(&write, &bearers(&write), None).unwrap();
        let (code, body) = status(&serving, &post, "/orders/7", "", Some("blue"));
        assert_eq!(code, 501);
        assert!(!String::from_utf8_lossy(&body).contains("a @command runs"));
    }

    #[test]
    fn a_query_route_is_served_with_query_and_needs_python() {
        let spec = r#"{"name":"Orders.search","method":"QUERY","path":"/orders","public":true,
            "allow":null,"essential":false,"gate":null,"page":null,"row":null,
            "reason":"it runs a Python handler"}"#;
        let manifest = manifest(spec);
        let app = app(&manifest, &Bearers::None, None).unwrap();
        assert_eq!(status(&app, &Method::QUERY, "/orders", "", None).0, 501);
        assert_eq!(status(&app, &Method::GET, "/orders", "", None).0, 405);
        assert_eq!(status(&app, &Method::HEAD, "/orders", "", None).0, 405);
    }

    #[test]
    fn a_fixed_answer_is_native_and_needs_no_database() {
        let spec = r#"{"name":"openapi","method":"GET","path":"/openapi.json","public":true,
            "allow":null,"essential":false,"gate":null,"page":null,"row":null,"reason":null,
            "fixed":{"headers":[["content-type","application/json"]],"body":"{\"openapi\":\"3.1.0\"}"}}"#;
        let bad = manifest(&spec.replace("content-type", "transfer-encoding"));
        let error = app(&bad, &Bearers::None, None).unwrap_err();
        assert!(error.contains("header transfer-encoding"), "{error}");
        let good = manifest(spec);
        assert_eq!(
            not_native(&good),
            vec!["jobs: jobs run in Python".to_owned()]
        );
        let served = app(&good, &Bearers::None, None).unwrap();
        let (code, body) = status(&served, &Method::GET, "/openapi.json", "", None);
        assert_eq!((code, &body[..]), (200, &br#"{"openapi":"3.1.0"}"#[..]));
        assert_eq!(
            status(&served, &Method::POST, "/openapi.json", "", None).0,
            405
        );
    }

    #[test]
    fn a_page_needs_the_database() {
        let page = r#"{"name":"Orders.recent","method":"GET","path":"/orders","public":false,
            "allow":null,"essential":false,"gate":null,"reason":null,"row":null,
            "page":{"query":[],"statements":["SELECT 1 LIMIT $1","SELECT 2 LIMIT $1"],"values":[],
                "filters":0,"size":2,"shown":[],"cursor":[[0,{"kind":"int","min":0,"max":9}]],
                "replica":false}}"#;
        let manifest = manifest(page);
        let error = app(&manifest, &bearers(&manifest), None).unwrap_err();
        assert!(error.contains("needs [database]"), "{error}");
    }

    #[test]
    fn a_native_manifest_installs_both_route_limits() {
        let spec = r#"{"name":"health","method":"GET","path":"/health","public":true,
            "allow":null,"essential":false,"gate":null,"page":null,"row":null,"reason":null,
            "rate":[2,60],"adaptive":[1,8,100],"fixed":{"headers":[],"body":"ready"}}"#;
        let manifest = manifest(spec);
        let app = app(&manifest, &Bearers::None, None).unwrap();
        let headers = HeaderMap::new();
        let head = Head {
            method: &Method::GET,
            path: "/health",
            query: "",
            headers: &headers,
            peer: None,
        };
        let first = app.admit(&head).unwrap();
        assert_eq!(app.admit(&head).unwrap_err().status, 503);
        drop(first);
        assert_eq!(status(&app, &Method::GET, "/health", "", None).0, 200);
        let refused = app.admit(&head).unwrap_err();
        assert_eq!(refused.status, 429);
        assert!(refused.headers.iter().any(|(name, value)| {
            *name == http::header::RETRY_AFTER
                && value.to_str().unwrap().parse::<u64>().unwrap() > 0
        }));
    }

    const ROW: &str = r#"{"name":"Orders.one","method":"GET","path":"/orders/{id}","public":false,
        "allow":null,"essential":false,"gate":null,"page":null,"reason":null,
        "row":{"kind":"get","key":{"name":"id","shape":{"kind":"int","min":1,"max":99,"nullable":false}},
            "statement":"SELECT \"id\" FROM \"orders\" WHERE \"id\" = $1 AND \"tenant\" = $2",
            "params":[["key"],["tenant"]],"shown":[{"name":"id","shape":{"kind":"int","min":0,"max":99,"nullable":false}}],
            "missing":"there is no such Order","tenant":true,"body":null,"query":[],"defaults":[],
            "version_at":null,"exists":null,"exists_params":[],"refs":[],"rules":[],"taken":"",
            "stale":"","in_use":"","timeout":10.0}}"#;

    #[test]
    fn a_row_route_is_native_and_needs_the_database() {
        let manifest = manifest(ROW);
        assert_eq!(
            not_native(&manifest),
            vec!["jobs: jobs run in Python".to_owned()]
        );
        let error = app(&manifest, &bearers(&manifest), None).unwrap_err();
        assert!(error.contains("Orders.one runs in the database"), "{error}");
    }

    #[tokio::test]
    async fn a_row_route_checks_the_key_before_the_database() {
        let manifest = manifest(ROW);
        let settings = Settings {
            host: "127.0.0.1".into(),
            port: 9,
            database: "none".into(),
            user: "none".into(),
            password: None,
            tls: Tls::Off,
            size: 1,
            wait: Duration::from_millis(10),
            statement: Duration::from_secs(1),
        };
        let pool = Pool::new(&settings).unwrap();
        let runtime = Handle::current();
        let app = app(&manifest, &bearers(&manifest), Some((&pool, &runtime))).unwrap();
        let get = Method::GET;
        assert_eq!(status(&app, &get, "/orders/7", "", None).0, 401);
        let (code, body) = status(&app, &get, "/orders/x", "", Some("blue"));
        assert_eq!(code, 400);
        assert!(
            std::str::from_utf8(&body)
                .unwrap()
                .contains(r#""in":"path","field":"id""#)
        );
        assert_eq!(status(&app, &get, "/orders/100", "", Some("blue")).0, 400);
        assert_eq!(
            status(&app, &Method::DELETE, "/orders/7", "", Some("blue")).0,
            405
        );
    }

    #[test]
    fn limits_follow_the_manifest() {
        let manifest = manifest("");
        let limits = limits(&manifest.limits).unwrap();
        assert_eq!(limits.max_inflight, 10);
        assert_eq!(limits.drain, Duration::from_secs(10));
    }

    #[test]
    fn a_hand_written_limit_is_checked_like_the_python_settings() {
        let good = manifest("").limits;
        assert!(limits(&good).is_ok());
        let mut bad = manifest("").limits;
        bad.max_connections = 0;
        assert!(limits(&bad).unwrap_err().contains("Limits.max_connections"));
        let mut bad = manifest("").limits;
        bad.max_body_bytes = 0;
        assert!(limits(&bad).unwrap_err().contains("Limits.max_body_bytes"));
        let mut bad = manifest("").limits;
        bad.tenant_burst = 0;
        assert!(limits(&bad).unwrap_err().contains("Limits.tenant_burst"));
        let mut bad = manifest("").limits;
        bad.max_memory = Some(0);
        assert!(limits(&bad).unwrap_err().contains("Limits.max_memory"));
        let mut bad = manifest("").limits;
        bad.tenant_rate = Some(0.0);
        assert!(limits(&bad).unwrap_err().contains("Limits.tenant_rate"));
        let mut rate = manifest("").limits;
        rate.tenant_rate = Some(2.5);
        assert!(limits(&rate).is_ok());
    }
}
