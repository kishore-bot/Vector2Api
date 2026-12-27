//! A read-only program sends statements that do not need each other in one go.
//! Each `get` and each `find` without a limit closes its trip in `compile_step`
//! (its rows are checked), but in a plan that writes nothing the next statement
//! may be sent before that check: the checks still run in the written order.

use crate::program::{Source, Trip};

/// Joins each trip with the one after it, when nothing there needs a result of
/// the first one and no `check` of the plan or new check of a value stands between.
pub(crate) fn join(trips: Vec<Trip>) -> Vec<Trip> {
    let mut out: Vec<Trip> = Vec::with_capacity(trips.len());
    for next in trips {
        match out.last_mut() {
            Some(last)
                if last.gates.is_empty()
                    && next.checks.iter().all(|check| last.checks.contains(check))
                    && !next.fills.iter().any(|(_, source)| reads(source, last.ops.start)) =>
            {
                last.fills.extend(next.fills);
                last.ops.end = next.ops.end;
                last.expects.extend(next.expects);
                last.gates = next.gates;
            }
            _ => out.push(next),
        }
    }
    out
}

/// Whether a value comes from a statement at `start` or after it.
fn reads(source: &Source, start: usize) -> bool {
    match source {
        Source::Prior { op, .. } | Source::Changed { op } => *op >= start,
        Source::Math { left, right, .. } => reads(left, start) || reads(right, start),
        Source::Items { of, .. }
        | Source::Repeat { of, .. }
        | Source::Document { of, .. }
        | Source::Cells { of, .. }
        | Source::Blind { of, .. }
        | Source::BlindAll { of, .. }
        | Source::NoNulls { of } => reads(of, start),
        Source::Seal { of, key, .. } | Source::Open { of, key, .. } => reads(of, start) || reads(key, start),
        Source::Const(_)
        | Source::Slot(_)
        | Source::Arg { .. }
        | Source::Now
        | Source::Tenant
        | Source::Actor
        | Source::Caller(_)
        | Source::NewKey { .. } => false,
    }
}
