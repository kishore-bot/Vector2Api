//! The rules of the module. Written and compiled; they need no server.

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
