use http::Method;

use super::*;

#[test]
fn a_reader_gets_a_batch_and_learns_what_it_lost() {
    let pulse = Arc::new(Pulse::new(3, 1, Duration::MAX).unwrap());
    for _ in 0..5 {
        pulse.start().finish(Some(200), Outcome::Completed);
    }
    let batch = pulse.read(0, 2);
    assert_eq!((batch.records.len(), batch.last, batch.lost), (2, 4, 2));
    let rest = pulse.read(batch.last, 10);
    assert_eq!((rest.records.len(), rest.last, rest.lost), (1, 5, 0));
    assert_eq!(pulse.read(99, 10).records.len(), 3);
}

#[test]
fn many_writers_lose_no_count_and_the_ring_stays_bounded() {
    let pulse = Arc::new(Pulse::new(8, 1, Duration::MAX).unwrap());
    pulse.declare([("GET", "/a")].into_iter());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..500 {
                    let request = pulse.start();
                    request.trace().matched(0);
                    request.finish(Some(200), Outcome::Completed);
                }
            });
        }
    });
    assert_eq!(pulse.totals()[0].classes[0], 4000);
    let batch = pulse.read(0, 100);
    assert!(batch.records.len() <= 8);
    assert_eq!(batch.last + pulse.dropped(), 4000);
}

#[test]
fn in_flight_counts_requests_until_they_end_and_no_job() {
    let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).unwrap());
    let (one, two) = (pulse.start(), pulse.start());
    let job = pulse.start_job("mail");
    assert_eq!(pulse.in_flight(), 2);
    one.finish(Some(200), Outcome::Completed);
    drop(two);
    drop(job);
    assert_eq!(pulse.in_flight(), 0);
}

#[test]
fn a_record_names_the_declared_route_and_no_value_of_the_request() {
    let pulse = Arc::new(Pulse::new(1, 1, Duration::MAX).unwrap());
    pulse.declare([("GET", "/users/{id}")].into_iter());
    let request = pulse.start();
    request.trace().method(&Method::from_bytes(b"SECRET-VALUE").unwrap());
    request.trace().matched(0);
    request.trace().tenant(&pulse, &"private-tenant");
    request.finish(Some(200), Outcome::Completed);
    let record = &pulse.snapshot().records[0];
    assert_eq!(record.route.as_deref(), Some("/users/{id}"));
    assert_eq!(record.method, Some("_OTHER"));
    let text = format!("{record:?}");
    assert!(!text.contains("private-tenant") && !text.contains("SECRET-VALUE"));
}

#[test]
fn pulse_retains_errors_and_slow_results_and_exports_in_completion_order() {
    assert!(Pulse::new(0, 0, Duration::MAX).is_none());
    assert!(Pulse::new(MAX_RECORDS + 1, 0, Duration::MAX).is_none());
    let pulse = Arc::new(Pulse::new(2, 0, Duration::MAX).unwrap());
    pulse.start().finish(Some(200), Outcome::Completed);
    assert!(pulse.snapshot().records.is_empty());
    let first = pulse.start();
    pulse.start().finish(Some(400), Outcome::Error);
    first.finish(Some(500), Outcome::Error);
    let snapshot = pulse.snapshot();
    assert_eq!(snapshot.records.len(), 2);
    let newer = &snapshot.records[0];
    let older = &snapshot.records[1];
    assert!(older.id < newer.id);
    assert!(newer.sequence < older.sequence);
    assert_eq!(pulse.records_after(newer.sequence).records[0].id, older.id);
    drop(pulse.start());
    let snapshot = pulse.snapshot();
    assert_eq!(snapshot.overwritten, 1);
    assert_eq!(snapshot.records[1].outcome.as_str(), "cancelled");
    assert_eq!(snapshot.records[1].events[0].kind.as_str(), "cancel");
    let slow = Arc::new(Pulse::new(1, 0, Duration::ZERO).unwrap());
    slow.start().finish(Some(204), Outcome::Completed);
    assert_eq!(slow.snapshot().records[0].events[0].kind, EventKind::Slow);
}

#[test]
fn pulse_bounds_spans_events_and_writes_under_contention() {
    let pulse = Arc::new(Pulse::new(1, 1, Duration::ZERO).unwrap());
    let request = pulse.start();
    let trace = request.trace();
    let parent = trace.span(SpanKind::Endpoint, None);
    for _ in 0..MAX_SPANS {
        drop(trace.span(SpanKind::Database, parent.id()));
    }
    for _ in 0..=MAX_EVENTS {
        trace.event(EventKind::Mark, parent.id());
    }
    drop(parent);
    request.finish(Some(504), Outcome::Deadline);
    let snapshot = pulse.snapshot();
    let record = &snapshot.records[0];
    assert_eq!(record.spans.len(), usize::from(MAX_SPANS));
    assert_eq!(record.spans[1].kind.as_str(), "database");
    assert_eq!(record.spans[1].parent, Some(record.spans[0].id));
    assert_eq!(record.events.len(), MAX_EVENTS);
    assert_eq!(record.events[MAX_EVENTS - 2].kind, EventKind::Deadline);
    assert_eq!(record.events[MAX_EVENTS - 1].kind, EventKind::Slow);
    let lock = pulse.ring.lock().unwrap();
    pulse.start().finish(Some(200), Outcome::Completed);
    drop(lock);
    assert_eq!(pulse.snapshot().dropped, 1);
}
