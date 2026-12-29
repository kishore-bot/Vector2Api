//! The totals as cumulative OTLP metrics.

use std::collections::BTreeMap;

use v2_observe_wire::Total;

use crate::names;
use crate::proto::Message;

const CUMULATIVE: u64 = 2;

pub(crate) struct Times {
    /// Since when the counts add up, and now.
    pub start_ns: u64,
    pub now_ns: u64,
}

/// A monotonic sum with one point for each `(attributes, value)`.
fn sum<A: Fn(&mut Message)>(scope: &mut Message, name: &str, times: &Times, points: impl Iterator<Item = (A, u64)>) {
    scope.message(2, |metric| {
        metric.bytes(1, name.as_bytes());
        metric.message(7, |sum| {
            for (attributes, value) in points {
                sum.message(1, |point| {
                    point.fixed64(2, times.start_ns);
                    point.fixed64(3, times.now_ns);
                    point.fixed64(6, value);
                    attributes(point);
                });
            }
            sum.uint(2, CUMULATIVE);
            sum.uint(3, 1);
        });
    });
}

fn route_of(point: &mut Message, field: u32, total: &Total) {
    let method = if total.method.is_empty() { "_OTHER" } else { &total.method };
    point.text(field, names::METHOD, method);
    if !total.route.is_empty() {
        point.text(field, names::ROUTE, &total.route);
    }
}

/// The buckets of the engine, added up to the limits of the conventions.
fn folded(bounds_ns: &[u64], buckets: &[u64]) -> [u64; names::BOUNDS_NS.len() + 1] {
    let mut out = [0; names::BOUNDS_NS.len() + 1];
    for (at, count) in buckets.iter().enumerate() {
        let to = bounds_ns
            .get(at)
            .map_or(names::BOUNDS_NS.len(), |upper| names::BOUNDS_NS.partition_point(|limit| limit < upper));
        out[to] += count;
    }
    out
}

/// The metrics of the scope. `lost` and `dropped` are what the export itself missed.
pub(crate) fn write(scope: &mut Message, times: &Times, bounds_ns: &[u64], totals: &[Total], lost: u64, dropped: u64) {
    scope.message(2, |metric| {
        metric.bytes(1, names::DURATION.as_bytes());
        metric.bytes(3, b"s");
        metric.message(9, |histogram| {
            for total in totals {
                let buckets = folded(bounds_ns, &total.counts.buckets);
                histogram.message(1, |point| {
                    point.fixed64(2, times.start_ns);
                    point.fixed64(3, times.now_ns);
                    point.fixed64(4, buckets.iter().sum());
                    point.double(5, total.counts.sum_ns as f64 / 1e9);
                    point.packed(6, buckets.into_iter());
                    point.packed(7, names::BOUNDS_NS.iter().map(|bound| (*bound as f64 / 1e9).to_bits()));
                    route_of(point, 9, total);
                    point.text(9, names::SCHEME, "https");
                    match total.status {
                        // Joined statuses: there is no one status to name.
                        0 => {}
                        1 => point.text(9, names::ERROR_TYPE, "cancelled"),
                        status => {
                            point.number(9, names::STATUS, status.into());
                            if status >= 500 {
                                point.text(9, names::ERROR_TYPE, &status.to_string());
                            }
                        }
                    }
                });
            }
            histogram.uint(2, CUMULATIVE);
        });
    });
    // One point for each route: a set of attributes must not come twice.
    let mut slow: BTreeMap<(&str, &str), (&Total, u64)> = BTreeMap::new();
    for total in totals.iter().filter(|total| total.counts.slow > 0) {
        slow.entry((&total.method, &total.route)).or_insert((total, 0)).1 += total.counts.slow;
    }
    let slow = slow.into_values().map(|(total, count)| (move |point: &mut Message| route_of(point, 7, total), count));
    sum(scope, "vector2.requests.slow", times, slow);
    let none = |_: &mut Message| {};
    sum(scope, "vector2.pulse.records.lost", times, std::iter::once((none, lost)));
    sum(scope, "vector2.otel.spans.dropped", times, std::iter::once((none, dropped)));
}
