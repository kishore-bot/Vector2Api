//! Pulse in the running app: `[pulse]` turns the recording on, and the engine
//! service `engine.pulse/1` gives modules a copy of it.
//!
//! `[after INT, limit INT]` answers `[last, lost, records, about, now]`, with `now`
//! as `[in_flight INT, memory_bytes INT or NULL]`, and last the calls of shared rates
//! that went on without their server, or NULL, and then the processor time of the
//! process in nanoseconds, or NULL. A third argument `true` asks
//! only for the database entries of the app, `[entry TEXT, ...]`, which answers
//! also when nothing is recorded: `/readyz` looks at them. A record is
//! `[sequence, method, route, status, outcome, ended_ns, duration_ns, tenant,
//! trace_id, parent_span, flags, spans, events, span_id]`; `about` is `[app, sample_every,
//! slow_ms, dropped, bounds_ns, totals]`; a total is `[method, route, status,
//! [2xx, 3xx, 4xx, 5xx, cancelled], slow, sum_ns, buckets]`. Only this process.

use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use http::HeaderMap;
use pyo3::PyResult;
use v2_abi::{Cell, FAILED, OK, REFUSED, Value};
use v2_config::{Config, PulseSettings};
use v2_core::pulse::{Pulse, Record};
use v2_loader::{Completer, Owned, WebRoute, cell_answer, failure};
use v2_runtime::{App as Routes, Service};
use v2_security::{Network, Proxies};

use crate::errors::{from_core, stop};

/// The most records one ask takes.
const MOST: usize = 4096;
/// `[app] name`, for what modules export.
static APP: OnceLock<String> = OnceLock::new();
/// The entries of `[db]` that name a kind, `""` for `[db]` itself.
static DATABASES: OnceLock<Vec<String>> = OnceLock::new();

/// From a loopback address, and no sign of a proxy that stands in for somebody else.
pub(super) fn local(address: Option<IpAddr>, headers: &HeaderMap) -> bool {
    let forwarded = ["forwarded", "x-forwarded-for", "x-real-ip", "via"];
    address.is_some_and(|address| address.to_canonical().is_loopback())
        && !forwarded.iter().any(|name| headers.contains_key(*name))
}

/// For calls of other services, which come on no route of the app.
static SERVED: Mutex<Option<Arc<Pulse>>> = Mutex::new(None);

pub(crate) fn served_pulse() -> Option<Arc<Pulse>> {
    SERVED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// `[pulse]` of the app, checked when the app is made.
pub(crate) struct Recording {
    settings: PulseSettings,
    trust: Vec<Network>,
}

impl Recording {
    /// Whether agent runs are recorded, and whether with their texts.
    pub(crate) fn agents(&self) -> (bool, bool) {
        (self.settings.enabled, self.settings.agent_texts)
    }

    /// `reader`: the module `pulse` is in use, which answers `/metrics` and health.
    pub(crate) fn read(config: &mut Config, reader: bool) -> PyResult<Self> {
        let settings = config.pulse().map_err(from_core)?;
        let _ = APP.set(config.app().map_err(from_core)?.name);
        // Only with the reader in use: reading the kinds marks their sections as used.
        if reader {
            let _ = DATABASES.set(databases(config));
        }
        if (settings.metrics || settings.health) && !reader {
            stop!("vector.toml [pulse]: metrics and health need the module pulse. Add \"pulse\" to [modules] use.");
        }
        let mut trust = Vec::with_capacity(settings.trust.len());
        for text in &settings.trust {
            let Some(network) = Network::parse(text) else {
                stop!("vector.toml [pulse] trust: {text} is not an address or a block such as 10.0.0.0/8");
            };
            trust.push(network);
        }
        Ok(Self { settings, trust })
    }

    /// The app with recording on. Without `enabled` it is returned as it is.
    pub(crate) fn apply(&self, app: Routes) -> PyResult<Routes> {
        if !self.settings.enabled {
            return Ok(app);
        }
        let slow = Duration::from_millis(self.settings.slow_ms);
        let Some(pulse) = Pulse::new(self.settings.keep, self.settings.sample_every, slow) else {
            stop!("vector.toml [pulse] keep must be from 1 to 65536");
        };
        let pulse = Arc::new(pulse);
        *SERVED.lock().unwrap_or_else(PoisonError::into_inner) = Some(pulse.clone());
        let app = app.with_pulse(pulse);
        // The header name is not used: only the list of addresses is asked.
        Ok(match Proxies::new(self.trust.clone(), "forwarded") {
            Some(trust) if !self.trust.is_empty() => app.with_pulse_trust(trust),
            _ => app,
        })
    }
}

fn databases(config: &mut Config) -> Vec<String> {
    let kinds = config.entry_kinds().into_iter();
    kinds.filter(|one| one.section == "db").map(|one| one.entry).collect()
}

/// The web paths of the module `pulse` that `[pulse]` switches on. Other modules
/// keep all their paths.
pub(crate) fn switched(config: &mut Config, module: &str, mut routes: Vec<WebRoute>) -> PyResult<Vec<WebRoute>> {
    if module == "pulse" {
        let settings = config.pulse().map_err(from_core)?;
        routes.retain(|route| match route.path.as_str() {
            "/metrics" => settings.metrics,
            "/healthz" | "/readyz" => settings.health,
            _ => true,
        });
        // Then the module never hears that a caller is on this computer.
        if !settings.local {
            routes.iter_mut().for_each(|route| route.headers.retain(|name| name != super::web::LOCAL));
        }
    }
    Ok(routes)
}

fn unsigned(value: u64) -> Owned {
    Owned::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

fn text(value: Option<&str>) -> Owned {
    value.map_or(Owned::Null, |value| Owned::Text(value.to_owned()))
}

fn record(record: &Record) -> Owned {
    let spans = record.spans.iter().map(|span| {
        Owned::List(vec![
            unsigned(span.id.into()),
            span.parent.map_or(Owned::Null, |parent| unsigned(parent.into())),
            text(Some(span.kind.as_str())),
            unsigned(span.start_ns),
            unsigned(span.duration_ns),
        ])
    });
    let events = record.events.iter().map(|event| {
        Owned::List(vec![
            event.parent.map_or(Owned::Null, |parent| unsigned(parent.into())),
            text(Some(event.kind.as_str())),
            unsigned(event.at_ns),
        ])
    });
    let parent = record.parent.as_ref();
    let trace = parent.or(record.own.as_ref());
    Owned::List(vec![
        unsigned(record.sequence),
        text(record.method),
        text(record.route.as_deref()),
        record.status.map_or(Owned::Null, |status| unsigned(status.into())),
        text(Some(record.outcome.as_str())),
        unsigned(record.ended_unix_ns),
        unsigned(record.duration_ns),
        // A hash: its bits matter, not its sign.
        record.tenant.map_or(Owned::Null, |tenant| Owned::Int(tenant as i64)),
        trace.map_or(Owned::Null, |one| Owned::Bytes(one.trace_id.to_vec().into())),
        parent.map_or(Owned::Null, |parent| Owned::Bytes(parent.span_id.to_vec().into())),
        parent.map_or(Owned::Null, |parent| unsigned(parent.flags.into())),
        Owned::List(spans.collect()),
        Owned::List(events.collect()),
        record.own.map_or(Owned::Null, |own| Owned::Bytes(own.span_id.to_vec().into())),
    ])
}

fn about(pulse: &Pulse) -> Owned {
    let numbers = |values: &[u64]| Owned::List(values.iter().map(|value| unsigned(*value)).collect());
    let totals = pulse.totals().into_iter().map(|total| {
        Owned::List(vec![
            Owned::Text(total.method.into()),
            Owned::Text(total.route.into()),
            unsigned(total.status.into()),
            numbers(&total.classes),
            unsigned(total.slow),
            unsigned(total.sum_ns),
            numbers(&total.buckets),
        ])
    });
    Owned::List(vec![
        text(APP.get().map(String::as_str)),
        unsigned(pulse.sample_every()),
        unsigned(pulse.slow_ns() / 1_000_000),
        unsigned(pulse.dropped()),
        numbers(&v2_core::tally::bounds_ns()),
        Owned::List(totals.collect()),
    ])
}

/// `engine.pulse/1`. A copy: no request waits for it.
pub(super) fn answer(app: Option<Arc<Routes>>, args: &Cell<'_>, done: Completer) {
    let (after, limit) = match args.get() {
        Value::List([after, limit]) => (after, limit),
        Value::List([_, _, ready]) if matches!(ready.get(), Value::Bool(true)) => {
            if app.is_none() {
                return done.answer(failure(FAILED, "unavailable", "the app is not running"));
            }
            let entries = DATABASES.get().into_iter().flatten();
            let entries = entries.map(|entry| Owned::Text(entry.clone())).collect();
            return done.answer(cell_answer(OK, Owned::List(entries)));
        }
        _ => return done.answer(failure(FAILED, "args", "engine.pulse takes a list: [after, limit]")),
    };
    let (Value::Int(after), Value::Int(limit)) = (after.get(), limit.get()) else {
        return done.answer(failure(FAILED, "args", "after and limit must be INT"));
    };
    let Some(app) = app else {
        return done.answer(failure(FAILED, "unavailable", "the app is not running"));
    };
    let Some(pulse) = app.pulse() else {
        let message = "vector.toml [pulse] enabled is not true, so nothing is recorded";
        return done.answer(failure(REFUSED, "E_PULSE_OFF", message));
    };
    let limit = usize::try_from(limit).unwrap_or(0).min(MOST);
    let batch = pulse.read(u64::try_from(after).unwrap_or(0), limit);
    let records = batch.records.iter().map(|one| record(one)).collect();
    // New values go at the end, after those that a reader knows.
    let now = Owned::List(vec![
        unsigned(u64::try_from(pulse.in_flight()).unwrap_or(u64::MAX)),
        v2_transport::resident_memory().map_or(Owned::Null, unsigned),
    ]);
    let cpu = v2_transport::cpu_ns().map_or(Owned::Null, unsigned);
    done.answer(cell_answer(
        OK,
        Owned::List(vec![
            unsigned(batch.last),
            unsigned(batch.lost),
            Owned::List(records),
            about(pulse),
            now,
            v2_transport::redis_rates::fallbacks().map_or(Owned::Null, unsigned),
            cpu,
        ]),
    ));
}

#[cfg(test)]
mod tests {
    use v2_config::Config;
    use v2_loader::WebRoute;

    use super::*;

    #[test]
    fn only_a_loopback_caller_without_a_proxy_is_local() {
        let at = |text: &str| text.parse::<IpAddr>().ok();
        let none = HeaderMap::new();
        assert!(local(at("127.0.0.1"), &none) && local(at("::1"), &none) && local(at("::ffff:127.0.0.1"), &none));
        assert!(!local(at("10.0.0.1"), &none) && !local(None, &none));
        for name in ["forwarded", "x-forwarded-for", "x-real-ip", "via"] {
            let mut headers = HeaderMap::new();
            headers.insert(name, http::HeaderValue::from_static("1.2.3.4"));
            assert!(!local(at("127.0.0.1"), &headers), "{name}");
        }
    }

    #[test]
    fn the_databases_of_the_app_are_those_of_db_with_a_kind() {
        let text = "[db]\nkind = \"sqlite\"\n[db.logs]\nkind = \"postgres\"\n[files]\nkind = \"local\"\n";
        let mut config = Config::of_text(text, "dev").expect("file");
        assert_eq!(databases(&mut config), ["", "logs"]);
    }

    #[test]
    fn paths_that_are_off_do_not_exist() {
        let route = |path: &str| WebRoute {
            method: "GET".into(),
            path: path.into(),
            mount: None,
            body_flow: false,
            trailers: false,
            entry: String::new(),
            module: "pulse".into(),
            service: "pulse.http/1".into(),
            headers: Vec::new(),
            public: true,
            max_body: 1,
            cookies: Vec::new(),
            sets_cookies: false,
            client: false,
            dpop: false,
            fresh: None,
            rate: None,
            session: None,
        };
        let all = || vec![route("/metrics"), route("/healthz"), route("/readyz")];
        let paths = |text: &str, module: &str| {
            let mut config = Config::of_text(text, "dev").expect("file");
            let kept = switched(&mut config, module, all()).expect("valid");
            kept.into_iter().map(|route| route.path).collect::<Vec<_>>()
        };
        assert!(paths("[pulse]\nenabled = true\n", "pulse").is_empty());
        assert_eq!(paths("[pulse]\nenabled = true\nhealth = true\n", "pulse"), ["/healthz", "/readyz"]);
        assert_eq!(paths("", "other").len(), 3);
    }
}
