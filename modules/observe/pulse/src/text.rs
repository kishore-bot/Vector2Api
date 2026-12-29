//! The report and the follow lines as text for a terminal.

use std::fmt::Write;

use crate::report::{Numbers, Report};
use crate::snapshot::Brief;

/// The routes and requests that the text shows; `--json` has all.
const ROWS: usize = 30;

fn ms(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.1}"))
}

pub(crate) fn numbers(all: &Numbers) -> String {
    format!(
        "{} requests, {} errors, {} slow, p50 {} ms, p95 {} ms, p99 {} ms",
        all.requests,
        all.errors,
        all.slow,
        ms(all.p50_ms),
        ms(all.p95_ms),
        ms(all.p99_ms)
    )
}

/// What is true now: requests that run, memory, and the processor, of which 100 %
/// is one core.
pub(crate) fn live(in_flight: Option<u64>, memory_bytes: Option<u64>, cpu_percent: Option<f64>) -> String {
    let mut text = String::new();
    if let Some(now) = in_flight {
        let _ = write!(text, ", {now} in flight");
    }
    if let Some(bytes) = memory_bytes {
        let _ = write!(text, ", {} MB in memory", bytes >> 20);
    }
    if let Some(percent) = cpu_percent {
        let _ = write!(text, ", CPU {percent:.0}% of one core");
    }
    text
}

/// Method and route come from the app's own declarations; nothing a client sent.
pub(crate) fn request(one: &Brief) -> String {
    let status = one.status.map_or_else(|| "-".to_owned(), |status| status.to_string());
    format!(
        "{:<7} {:<40} {status:>3} {:>9.1} ms {}{}",
        one.method.as_deref().unwrap_or("-"),
        one.route.as_deref().unwrap_or("(no route)"),
        one.ms,
        one.outcome,
        if one.slow { " slow" } else { "" }
    )
}

/// The shared cache and the shared rates, when the app has them.
fn shared(cache: Option<[u64; 3]>, rates: Option<u64>) -> String {
    let mut text = String::new();
    if let Some([hits, misses, fallbacks]) = cache {
        let _ = write!(text, "\nshared cache: {hits} hits, {misses} misses, {fallbacks} without the server");
    }
    if let Some(fallbacks) = rates {
        let _ = write!(text, "\nshared rates: {fallbacks} counted on the machine, without the server");
    }
    text
}

pub(crate) fn report(report: &Report) -> String {
    let mut text = format!(
        "{}: {} worker(s), slow from {} ms{}\nlast minute: {}, {:.1} a second\n\n",
        report.app,
        report.workers,
        report.slow_ms,
        live(report.in_flight, report.memory_bytes, report.cpu_percent) + &shared(report.cache, report.rate_fallbacks),
        numbers(&report.minute),
        report.per_second
    );
    let _ = writeln!(text, "since the start:\n{:<7} {:<40} {:>9} {:>6} {:>6} {:>6} {:>9} {:>9}", "", "route", "requests", "5xx", "4xx", "slow", "p50 ms", "p99 ms");
    for route in report.routes.iter().take(ROWS) {
        let name = if route.route.is_empty() { "(no route)" } else { &route.route };
        let n = &route.numbers;
        let _ = writeln!(
            text,
            "{:<7} {name:<40} {:>9} {:>6} {:>6} {:>6} {:>9} {:>9}",
            route.method, n.requests, n.errors, n.client_errors, n.slow, ms(n.p50_ms), ms(n.p99_ms)
        );
    }
    if report.routes.len() > ROWS {
        let _ = writeln!(text, "and {} more routes: --json shows all", report.routes.len() - ROWS);
    }
    let shown = report.recent.len().min(ROWS);
    if shown > 0 {
        let _ = writeln!(text, "\nkept requests (errors, slow and sampled ones), newest last:");
        for one in &report.recent[report.recent.len() - shown..] {
            let _ = writeln!(text, "{}", request(one));
        }
    }
    if report.lost > 0 {
        let _ = writeln!(text, "\n{} kept requests were lost before a reader got them. Raise [pulse] keep.", report.lost);
    }
    text
}
