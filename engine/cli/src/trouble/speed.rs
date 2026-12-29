//! The numbers of Pulse without the names of the app, and whether it got slower.

use serde_json::Value;

/// Requests that both halves need, so that chance is no loss of speed.
const ENOUGH: u64 = 100;
/// So much slower is told.
const SLOWER: f64 = 1.5;
const ROUTES: usize = 5;

#[derive(Debug, PartialEq)]
pub(crate) struct Route {
    pub method: String,
    pub requests: u64,
    pub errors: u64,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Speed {
    pub workers: u64,
    pub per_second: f64,
    pub in_flight: Option<u64>,
    pub memory_mib: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub requests: u64,
    pub errors: u64,
    /// The slowest by p95.
    pub routes: Vec<Route>,
    /// p95 of the older and of the newer half of the last ten minutes, and the
    /// requests a second of both.
    pub halves: Option<[(f64, f64); 2]>,
}

impl Speed {
    pub fn slower(&self) -> Option<f64> {
        let [old, new] = self.halves?;
        let times = new.0 / old.0.max(0.01);
        (times >= SLOWER).then_some(times)
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap_or(0)
}

/// The p95 of some slots: the one of the slot in the middle, by requests.
fn half(slots: &[Value]) -> Option<(f64, f64)> {
    let requests: u64 = slots.iter().map(|one| number(one, "requests")).sum();
    if requests < ENOUGH {
        return None;
    }
    let mut all: Vec<(f64, u64)> = slots.iter().filter_map(|one| Some((one["p95_ms"].as_f64()?, number(one, "requests")))).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut passed = 0;
    let found = all.iter().find(|one| {
        passed += one.1;
        passed * 2 >= requests
    })?;
    Some((found.0, requests as f64 / (slots.len() as f64 * 10.0)))
}

pub(crate) fn of(told: &Value) -> Speed {
    let list = |key: &str| told[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut routes: Vec<Route> = list("routes")
        .iter()
        .map(|one| Route {
            // Only the methods of HTTP: another word would be one of the app.
            method: one["method"].as_str().filter(|word| ["GET", "POST", "PUT", "PATCH", "DELETE", "QUERY", "HEAD"].contains(word)).unwrap_or("other").into(),
            requests: number(one, "requests"),
            errors: number(one, "errors"),
            p50: one["p50_ms"].as_f64(),
            p95: one["p95_ms"].as_f64(),
        })
        .collect();
    let sum = |of: fn(&Route) -> u64| routes.iter().map(of).sum();
    let (requests, errors) = (sum(|one| one.requests), sum(|one| one.errors));
    routes.sort_by(|a, b| b.p95.unwrap_or(0.0).total_cmp(&a.p95.unwrap_or(0.0)));
    routes.truncate(ROUTES);
    let slots = list("series");
    let (old, new) = slots.split_at(slots.len() / 2);
    Speed {
        workers: number(told, "workers"),
        per_second: told["per_second"].as_f64().unwrap_or(0.0),
        in_flight: told["in_flight"].as_u64(),
        memory_mib: told["memory_bytes"].as_u64().map(|bytes| bytes >> 20),
        cpu_percent: told["cpu_percent"].as_f64(),
        requests,
        errors,
        routes,
        halves: half(old).zip(half(new)).map(|(old, new)| [old, new]),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::of;

    #[test]
    fn a_loss_of_speed_is_seen_and_no_name_of_the_app_stays() {
        let slot = |p95: f64| json!({"start_s": 1, "requests": 50, "p95_ms": p95});
        let told = json!({"workers": 2, "per_second": 5.0, "app": "secret-shop",
            "routes": [{"method": "GET", "route": "/patients/{id}", "requests": 400, "errors": 2, "p50_ms": 1.0, "p95_ms": 9.0},
                       {"method": "ANN", "route": "/x", "requests": 1, "errors": 0, "p50_ms": 1.0, "p95_ms": 99.0}],
            "series": [slot(2.0), slot(2.2), slot(2.1), slot(8.0), slot(9.0), slot(7.5)]});
        let speed = of(&told);
        assert_eq!((speed.requests, speed.errors, speed.routes[0].method.as_str()), (401, 2, "other"));
        assert!(speed.slower().is_some_and(|times| (3.0..5.0).contains(&times)), "{speed:?}");
        assert!(!format!("{speed:?}").contains("patients") && !format!("{speed:?}").contains("shop"));
        // Too few requests prove nothing, and the same speed is no loss.
        assert!(of(&json!({"series": [{"requests": 3, "p95_ms": 1.0}, {"requests": 3, "p95_ms": 90.0}]})).halves.is_none());
        assert!(of(&json!({"series": [slot(2.0), slot(2.0), slot(2.1), slot(2.2)]})).slower().is_none());
    }
}
