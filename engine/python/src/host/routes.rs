//! Turns the operations of an application into routes of the engine.

use std::collections::HashMap;
use std::sync::Arc;

use v2_config::LimitSettings;
use v2_core::limits::Gate;
use v2_core::{TenantLimits, Tenants};
use v2_router::QuerySchema;
use v2_runtime::Route;
use v2_security::{RateStore, local_rates};

use super::auth::FixedAuth;
use super::direct::{self, Direct};
use crate::bridge::inbox::{Inbox, operation};
use crate::declare::Operation;

/// The limits of each tenant, for all routes of the app and of its modules. Per
/// worker: with several workers, each one counts its own tenants.
pub(super) fn tenants(count: usize, limits: &LimitSettings) -> Arc<Tenants> {
    let per_tenant = TenantLimits {
        inflight: limits.tenant_inflight,
        rate: limits.tenant_rate.map(|rate| (rate, limits.tenant_burst)),
    };
    Arc::new(Tenants::new(count, per_tenant))
}

/// One route for each operation. The number of a route is the number of its handler.
///
/// `directs` has the module call of each operation that needs no Python.
/// `counters` are the rate counters that the workers share. Without them each
/// process counts its own callers.
pub(super) fn routes<'a>(
    operations: impl Iterator<Item = &'a Operation>,
    directs: Vec<Option<Direct>>,
    inbox: &Arc<Inbox>,
    auth: Arc<FixedAuth>,
    tenants: &Arc<Tenants>,
    counters: Option<Arc<dyn RateStore>>,
    // For each unit: the gate of its feature.
    features: &[Option<Arc<Gate>>],
) -> Vec<Route> {
    let mut rates = counters;
    let mut gates: HashMap<usize, Arc<Gate>> = HashMap::new();
    let mut routes = Vec::new();
    for ((number, from), direct) in operations.enumerate().zip(directs) {
        let (method, path) = (from.method.clone(), &from.path);
        let route = match direct {
            Some(direct) => Route::new(method, path, direct::operation(direct, auth.clone())),
            None => Route::new(method, path, operation(inbox.clone(), number)),
        };
        let mut route = route
            .path_params(from.path_params.clone())
            .query(QuerySchema::new(from.query_params.clone()))
            .json_body(from.body.clone())
            .essential(from.essential)
            .streams(from.streams)
            .etag(from.etag)
            .client(from.client)
            .tenants(tenants.clone());
        if let Some(version) = &from.version {
            route = route.version(version.clone());
        }
        // In front of the gate of the unit. A refusal there gives this place back.
        if let Some(gate) = features.get(from.unit).and_then(Option::as_ref) {
            route = route.outer_gate(gate.clone());
        }
        if let Some(most) = from.gate {
            let gate = gates.entry(from.unit).or_insert_with(|| Gate::new(most));
            route = route.gate(gate.clone());
        }
        if !from.public {
            route = route.bearer(auth.clone());
        }
        if let Some(permission) = &from.allow {
            route = route.allow(permission);
        }
        if let Some(rate) = from.rate {
            route = route.caller_rate(rate, rates.get_or_insert_with(local_rates).clone());
        }
        if let Some(limit) = from.adaptive {
            route = route.adaptive_limit(limit);
        }
        routes.push(route);
    }
    routes
}
