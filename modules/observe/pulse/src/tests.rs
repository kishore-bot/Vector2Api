//! The rules of the module. Written and compiled; they need no server.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use v2_observe_wire::{About, Batch, Counts, Record, Total};

use crate::collect::{Collected, RECENT};
use crate::history::{ROUTES, SLOTS};
use crate::{prometheus, report, store};

fn counts(ok: u64) -> Counts {
    Counts { classes: [ok, 0, 0, 0, 0], slow: 0, sum_ns: ok * 1_000, buckets: vec![ok, 0] }
}

fn batch(routes: usize, ok: u64, records: usize) -> Batch {
    let total = |at| Total { method: "GET".into(), route: format!("/r{at}"), status: 200, counts: counts(ok) };
    let record = |sequence| Record { sequence, outcome: "completed".into(), ..Record::default() };
    Batch {
        last: records as u64,
        lost: 1,
        records: (1..=records as u64).map(record).collect(),
        about: About {
            app: "a\"b".into(),
            bounds_ns: vec![5_000_000],
            totals: (0..routes).map(total).collect(),
            ..About::default()
        },
        ..Batch::default()
    }
}

#[test]
fn memory_stays_bounded_by_routes_time_and_records() {
    let mut collected = Collected::new(7);
    for round in 0..(SLOTS as u64 * 2) {
        collected.take(batch(ROUTES + 50, round + 1, RECENT + 10), round * 10_000);
    }
    let snapshot = collected.snapshot((SLOTS as u64 * 2 - 1) * 10_000);
    assert_eq!(snapshot.recent.len(), RECENT);
    assert_eq!(snapshot.series.len(), SLOTS);
    assert!(snapshot.minute.len() <= ROUTES + 1);
    // Nothing is lost when routes are folded into "(other)".
    let folded: u64 = snapshot.series.iter().map(|point| point.counts.requests()).sum();
    assert_eq!(folded, (ROUTES + 50) as u64 * SLOTS as u64);
}

#[test]
fn workers_are_merged_and_metrics_keep_them_apart() {
    let (mut one, mut two) = (Collected::new(1), Collected::new(2));
    one.take(batch(1, 3, 0), 1_000);
    two.take(batch(1, 4, 0), 1_000);
    let workers = [one.snapshot(2_000), two.snapshot(2_000)];
    let report = report::of(&workers, 2_000);
    assert_eq!((report.workers, report.routes[0].numbers.requests, report.lost), (2, 7, 2));
    let text = prometheus::text(&workers);
    assert!(text.contains("vector2_requests_total{method=\"GET\",route=\"/r0\",worker=\"2\",status=\"2xx\"} 4"));
    assert!(text.contains("le=\"0.005\"} 3"));
    assert_eq!(report::of(&[], 0).minute.p50_ms, None);
}

#[cfg(unix)]
#[test]
fn files_are_private_and_old_ones_are_not_read() {
    let app = std::env::temp_dir().join(format!("v2-pulse-test-{}", std::process::id()));
    std::fs::create_dir_all(&app).expect("folder");
    let mut collected = Collected::new(5);
    collected.take(batch(1, 1, 1), 10_000);
    let own = store::Own::new(&app, 5);
    own.write(&collected.snapshot(10_000)).expect("written");
    let folder = app.join(".vector/pulse");
    let mode = |path: &std::path::Path| std::fs::metadata(path).expect("there").permissions().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&folder.join("worker-5.json"))), (0o700, 0o600));
    assert_eq!(store::read(&app, 11_000).len(), 1);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).expect("mode");
    assert!(store::read(&app, 11_000).is_empty(), "others could have written it");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).expect("mode");
    assert!(store::read(&app, 60_000).is_empty());
    let _ = std::fs::remove_dir_all(&app);
}

#[test]
fn metrics_need_this_computer_or_the_permission() {
    let allowed = crate::http::allowed;
    assert_eq!(allowed(true, None, "pulse.read"), Ok(()));
    assert_eq!(allowed(false, None, "pulse.read"), Err(401));
    assert_eq!(allowed(false, Some(&["orders.read"]), "pulse.read"), Err(403));
    assert_eq!(allowed(false, Some(&["pulse.read"]), "pulse.read"), Ok(()));
}

#[test]
fn what_the_module_writes_is_what_the_extension_shows() {
    use crate::command::frame;
    use crate::pulse_line::{Shown, shown};

    let mut collected = Collected::new(9);
    let mut first = batch(1, 1, 0);
    (first.in_flight, first.memory_bytes) = (Some(2), Some(3 << 20));
    first.lost = 0;
    collected.take(first.clone(), 1_000);
    let mut seen = std::collections::BTreeMap::new();
    // The first reading only marks where the worker is.
    frame(&mut seen, &[collected.snapshot(1_000)], true);
    let mut next = batch(1, 5, 1);
    next.lost = 0;
    next.records[0].sequence = 1;
    next.records[0].duration_ns = 2_500_000;
    next.records[0].route = Some("/orders".into());
    next.records[0].method = Some("GET".into());
    next.records[0].status = Some(200);
    (next.in_flight, next.memory_bytes) = (first.in_flight, first.memory_bytes);
    collected.take(next, 2_000);
    let lines = frame(&mut seen, &[collected.snapshot(2_000)], true);
    let lines: Vec<Shown> = lines.iter().map(|line| shown(line)).collect();
    assert_eq!(
        lines,
        [
            Shown::Log("200  GET /orders  2.5 ms  completed".into()),
            // Four requests in the second; all of them below 5 ms.
            Shown::Log("1 s: 4 requests, 0 errors, 0 slow, 2 in flight  p99 5.0 ms  3 MB".into()),
        ]
    );
}

#[test]
fn live_numbers_are_summed_over_workers_and_shown_as_gauges() {
    let (mut one, mut two) = (Collected::new(1), Collected::new(2));
    for (worker, running) in [(&mut one, 3), (&mut two, 4)] {
        let mut read = batch(1, 1, 0);
        read.in_flight = Some(running);
        worker.take(read, 1_000);
    }
    let workers = [one.snapshot(2_000), two.snapshot(2_000)];
    let report = report::of(&workers, 2_000);
    assert_eq!((report.in_flight, report.memory_bytes), (Some(7), None));
    assert!(prometheus::text(&workers).contains("vector2_requests_in_flight{worker=\"2\"} 4"));
}

#[test]
fn a_look_at_the_databases_is_one_at_a_time_and_kept() {
    use std::time::{Duration, Instant};

    use crate::ready::{Found, Known, Readiness};

    let logs = || Found { down: vec!["logs".into()], slow: Vec::new() };
    let (mut readiness, start) = (Readiness::default(), Instant::now());
    assert_eq!(readiness.ask(start), Known::Look);
    assert_eq!(readiness.ask(start), Known::Busy(None));
    assert!(readiness.keep(start, logs()));
    assert_eq!(readiness.ask(start + Duration::from_secs(1)), Known::Fresh(logs()));
    let later = start + Duration::from_secs(6);
    assert_eq!(readiness.ask(later), Known::Look);
    assert_eq!(readiness.ask(later), Known::Busy(Some(logs())));
    assert!(!readiness.keep(later, logs()), "nothing changed");
    assert!(readiness.keep(later, Found::default()));
}

#[test]
fn only_two_misses_make_a_database_down() {
    use std::time::Duration;

    use crate::ready::{Answer, verdict};

    let limit = Duration::from_secs(2);
    let quick = Some(Duration::from_millis(10));
    assert_eq!(verdict(quick, false, limit), Answer::Up);
    assert_eq!(verdict(quick, true, limit), Answer::Slow);
    assert_eq!(verdict(Some(Duration::from_millis(1500)), false, limit), Answer::Slow);
    assert_eq!(verdict(None, true, limit), Answer::Down);
}

#[test]
fn only_a_caller_with_rights_reads_which_database_is_down() {
    use crate::ready::Found;

    let readiness = crate::http::readiness;
    let down = Found { down: vec![String::new()], slow: vec!["logs".into()] };
    assert_eq!(readiness(Some(&down), false), (503, "not ready\n".to_owned()));
    assert_eq!(readiness(Some(&down), true).1, "not ready\nno answer: db\nslow: db.logs\n");
    let slow = Found { down: Vec::new(), slow: vec!["logs".into()] };
    assert_eq!(readiness(Some(&slow), true), (200, "ready\nslow: db.logs\n".to_owned()));
    assert_eq!(readiness(None, true).0, 503);
}

#[test]
fn only_the_end_of_a_look_lets_the_next_one_start() {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use crate::ready::{Known, Looking, Readiness};

    let shared = Arc::new(Mutex::new(Readiness::default()));
    let ask = || shared.lock().expect("lock").ask(Instant::now());
    assert_eq!(ask(), Known::Look);
    // The guard belongs to the look. A caller that leaves holds nothing.
    let look = Looking(Arc::clone(&shared));
    assert_eq!(ask(), Known::Busy(None));
    assert_eq!(ask(), Known::Busy(None));
    // A look that ends without a result, as when the module closes.
    drop(look);
    assert_eq!(ask(), Known::Look);
}

#[test]
fn the_processor_is_summed_over_workers_and_a_new_count_is_a_gap() {
    use crate::command::frame;
    use v2_studio_format::Pulse;

    let at = |worker: &mut Collected, cpu_ms: u64, now: u64| {
        let mut read = batch(1, 1, 0);
        read.cpu_ns = Some(cpu_ms * 1_000_000);
        worker.take(read, now);
        worker.snapshot(now)
    };
    let second = |lines: Vec<String>| {
        let pulse: Pulse = serde_json::from_str(lines.last().expect("a line")).expect("json");
        pulse.second.expect("a second")
    };
    let (mut one, mut two) = (Collected::new(1), Collected::new(2));
    let mut seen = std::collections::BTreeMap::new();
    let first = second(frame(&mut seen, &[at(&mut one, 0, 1_000), at(&mut two, 0, 1_000)], true));
    assert_eq!(first.cpu_percent, None, "one reading says nothing");
    // 250 ms and 500 ms of processor in one second.
    let workers = [at(&mut one, 250, 2_000), at(&mut two, 500, 2_000)];
    let next = second(frame(&mut seen, &workers, true));
    assert_eq!(next.cpu_percent, Some(75.0));
    assert_eq!(next.per_worker.len(), 2);
    // A file that did not change keeps its share, so the sum does not jump.
    let held = second(frame(&mut seen, &[workers[0].clone(), at(&mut two, 600, 3_000)], true));
    assert_eq!(held.cpu_percent, Some(35.0));
    // A smaller count is a new process: no share, never a spike.
    let reset = second(frame(&mut seen, &[at(&mut one, 10, 4_000)], true));
    assert_eq!((reset.cpu_percent, reset.per_worker[0].cpu_percent), (None, None));
}
