//! The Prometheus text form. One series for each worker, so a restarted worker is
//! a counter reset and not a sum that goes down.

use std::fmt::Write;

use crate::report::merged;
use crate::snapshot::Snapshot;

pub(crate) const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
/// The limits that are shown, in nanoseconds: those of OpenTelemetry. Each one is
/// a limit of the engine, so adding up to it loses nothing.
const SHOWN: [u64; 14] = [
    5_000_000, 10_000_000, 25_000_000, 50_000_000, 75_000_000, 100_000_000, 250_000_000, 500_000_000,
    750_000_000, 1_000_000_000, 2_500_000_000, 5_000_000_000, 7_500_000_000, 10_000_000_000,
];
const STATUS: [&str; 5] = ["2xx", "3xx", "4xx", "5xx", "cancelled"];

fn label(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

pub(crate) fn text(workers: &[Snapshot]) -> String {
    let mut requests = String::from("# TYPE vector2_requests_total counter\n");
    let mut times = String::from("# TYPE vector2_request_duration_seconds histogram\n");
    let mut slow = String::from("# TYPE vector2_slow_requests_total counter\n");
    let mut lost = String::from("# TYPE vector2_pulse_lost_records_total counter\n");
    let mut running = String::from("# TYPE vector2_requests_in_flight gauge\n");
    let mut memory = String::from("# TYPE vector2_process_resident_memory_bytes gauge\n");
    let mut cpu = String::from("# TYPE vector2_process_cpu_seconds_total counter\n");
    let mut cache = String::new();
    for (place, name) in ["hits", "misses", "fallbacks"].iter().enumerate() {
        for (worker, counts) in workers.iter().filter_map(|one| Some((one, one.cache?))) {
            if !cache.contains(&format!("vector2_cache_{name}_total counter")) {
                let _ = writeln!(cache, "# TYPE vector2_cache_{name}_total counter");
            }
            let _ = writeln!(cache, "vector2_cache_{name}_total{{worker=\"{}\"}} {}", worker.pid, counts[place]);
        }
    }
    for (worker, count) in workers.iter().filter_map(|one| Some((one, one.rate_fallbacks?))) {
        if !cache.contains("vector2_rate_fallbacks_total counter") {
            cache.push_str("# TYPE vector2_rate_fallbacks_total counter\n");
        }
        let _ = writeln!(cache, "vector2_rate_fallbacks_total{{worker=\"{}\"}} {count}", worker.pid);
    }
    for worker in workers {
        let pid = worker.pid;
        if let Some(now) = worker.in_flight {
            let _ = writeln!(running, "vector2_requests_in_flight{{worker=\"{pid}\"}} {now}");
        }
        if let Some(bytes) = worker.memory_bytes {
            let _ = writeln!(memory, "vector2_process_resident_memory_bytes{{worker=\"{pid}\"}} {bytes}");
        }
        if let Some(used) = worker.cpu_ns {
            let _ = writeln!(cpu, "vector2_process_cpu_seconds_total{{worker=\"{pid}\"}} {}", used as f64 / 1e9);
        }
        let _ = writeln!(lost, "vector2_pulse_lost_records_total{{worker=\"{pid}\"}} {}", worker.lost);
        // One series for each route: the statuses are joined into classes.
        for ((method, route), counts) in merged(worker.totals.iter()) {
            let names = format!("method=\"{}\",route=\"{}\",worker=\"{pid}\"", label(&method), label(&route));
            for (status, count) in STATUS.iter().zip(counts.classes).filter(|(_, count)| *count > 0) {
                let _ = writeln!(requests, "vector2_requests_total{{{names},status=\"{status}\"}} {count}");
            }
            let _ = writeln!(slow, "vector2_slow_requests_total{{{names}}} {}", counts.slow);
            for limit in SHOWN {
                let below = worker.bounds_ns.iter().zip(&counts.buckets).take_while(|(bound, _)| **bound <= limit);
                let below: u64 = below.map(|(_, count)| count).sum();
                let _ = writeln!(
                    times,
                    "vector2_request_duration_seconds_bucket{{{names},le=\"{}\"}} {below}",
                    limit as f64 / 1e9
                );
            }
            let all: u64 = counts.buckets.iter().sum();
            let _ = writeln!(times, "vector2_request_duration_seconds_bucket{{{names},le=\"+Inf\"}} {all}");
            let _ = writeln!(times, "vector2_request_duration_seconds_sum{{{names}}} {}", counts.sum_ns as f64 / 1e9);
            let _ = writeln!(times, "vector2_request_duration_seconds_count{{{names}}} {all}");
        }
    }
    requests + &times + &slow + &lost + &running + &memory + &cpu + &cache
}
