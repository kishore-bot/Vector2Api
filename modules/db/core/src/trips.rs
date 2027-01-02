//! Statements that do not need each other go in one trip. Each `get` and each
//! `find` without a limit closes its trip in `compile_step` (its rows are
//! checked), but the next READ may be sent before that check: the checks still
//! run in the written order. In a plan that writes, this holds for the reads
//! after its last write only.

use crate::compile::is_write;
use crate::op::Op;
use crate::program::{Check, Source, Trip};

/// Joins each trip with the one after it, when nothing there needs a result of
/// the first one and no `check` of the plan stands between. A new check of a value is
/// kept with its place, so a bad value is still told after what came before it.
pub(crate) fn join(trips: Vec<Trip>) -> Vec<Trip> {
    let mut out: Vec<Trip> = Vec::with_capacity(trips.len());
    for next in trips {
        match out.last_mut() {
            Some(last)
                if last.gates.is_empty() && !next.fills.iter().any(|(_, source)| reads(source, last.ops.start)) =>
            {
                let known = |check: &Check| {
                    last.checks.contains(check) || last.late.iter().any(|(_, checks)| checks.contains(check))
                };
                let new: Vec<Check> = next.checks.into_iter().filter(|check| !known(check)).collect();
                if !new.is_empty() {
                    last.late.push((next.ops.start, new));
                }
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

/// [`join`] for a plan that writes or locks: joins each trip after the last
/// write with the one before it. Nothing is joined to a trip whose write has a
/// check of its rows still to come, and no read moves before a write when
/// filling its values could fail.
pub(crate) fn join_after_writes(trips: Vec<Trip>, ops: &[Op]) -> Vec<Trip> {
    let Some(written) = ops.iter().rposition(is_write) else { return join(trips) };
    let mut out: Vec<Trip> = Vec::with_capacity(trips.len());
    for next in trips {
        match out.last_mut() {
            Some(last)
                if next.ops.start > written
                    && last.gates.is_empty()
                    && last.expects.iter().all(|expect| expect.op > written)
                    && next.checks.iter().all(|check| last.checks.contains(check))
                    && next.fills.iter().all(|(_, source)| cannot_fail(source, last.ops.start)) =>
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

/// A value of the request, or one of a statement that ran before `start`.
fn cannot_fail(source: &Source, start: usize) -> bool {
    match source {
        Source::Const(_) | Source::Slot(_) | Source::Arg { .. } | Source::Now | Source::Tenant => true,
        Source::Prior { op, .. } => *op < start,
        _ => false,
    }
}

/// Whether a value comes from a statement at `start` or after it.
fn reads(source: &Source, start: usize) -> bool {
    match source {
        Source::Prior { op, .. } | Source::Priors { op, .. } | Source::Changed { op } => *op >= start,
        Source::Math { left, right, .. } => reads(left, start) || reads(right, start),
        Source::Items { of, .. }
        | Source::Repeat { of, .. }
        | Source::Document { of, .. }
        | Source::Cells { of, .. }
        | Source::Blind { of, .. }
        | Source::BlindAll { of, .. }
        | Source::SortKey { of, .. }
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
