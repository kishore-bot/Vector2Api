use std::sync::Arc;
use std::time::Duration;

use super::{Outcome, Pulse};
use crate::parent::Parent;

const FROM: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

#[test]
fn a_served_call_goes_on_with_the_trace_and_is_kept_when_the_caller_keeps_it() {
    let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).expect("size"));
    let from = Parent::parse(FROM.as_bytes()).expect("valid");
    let request = pulse.start_served("P.price", Some(from));
    let onward = request.trace().context().expect("context");
    assert_eq!(onward.trace_id, from.trace_id);
    assert_ne!(onward.span_id, from.span_id);
    assert_eq!(Parent::parse(onward.to_text().as_bytes()), Some(onward));
    request.finish(Some(200), Outcome::Completed);
    let record = pulse.snapshot().records.remove(0);
    assert_eq!((record.parent, record.own), (Some(from), Some(onward)));
}

#[test]
fn without_a_caller_the_trace_is_new_and_the_sampling_is_ours() {
    let pulse = Arc::new(Pulse::new(4, 0, Duration::MAX).expect("size"));
    let request = pulse.start();
    let one = request.trace().context().expect("context");
    assert_eq!((one.flags, request.trace().context()), (0, Some(one)));
    let other = pulse.start();
    assert_ne!(one.trace_id, other.trace().context().expect("context").trace_id);
    // Ended, not dropped: a call that was cut off is always kept.
    other.finish(Some(200), Outcome::Completed);
    // A header of a client never turns the sampling on.
    request.trace().parent(Parent::parse(FROM.as_bytes()).expect("valid"));
    request.finish(Some(200), Outcome::Completed);
    assert!(pulse.snapshot().records.is_empty());
}
