//! `@cached` on one plan, at the start: what may not be kept is refused with the
//! name of the function.

use crate::cache::{Keep, MOST_SECONDS};
use crate::db::Db;
use crate::driver::Driver;
use crate::error::{Error, Res};
use crate::op::Op;
use crate::program::{Program, Reply, Source};
use crate::retry::Pause;

impl<D: Driver, P: Pause> Db<D, P> {
    /// Keeps the answers of `plan` for `seconds` seconds.
    ///
    /// # Errors
    /// The plan writes or locks, or answers an encrypted field, or `seconds` is
    /// out of its range.
    pub fn keep_answers(&mut self, plan: usize, seconds: i64) -> Res<()> {
        let id = self.cache.next_id();
        let ready = self
            .plans
            .get_mut(plan)
            .ok_or_else(|| Error::new("@cached", format!("there is no plan {plan}")))?;
        let refuse = |why: &str| Err(Error::new(format!("@cached on \"{}\"", ready.name), why));
        let Some(seconds) = u32::try_from(seconds).ok().filter(|seconds| (1..=MOST_SECONDS).contains(seconds)) else {
            return refuse("seconds is a whole number from 1 to 86400");
        };
        for variant in ready.variants.made() {
            let program = &variant.program;
            if program.writes || program.ops.iter().any(holds) {
                return refuse("the function writes or locks rows, so its answer cannot be kept; remove @cached");
            }
            if opens(program) {
                return refuse("the function answers an Encrypted() field, which is never kept; remove @cached or leave the field out");
            }
        }
        ready.keep = Some(Keep { seconds, id });
        Ok(())
    }
}

fn holds(op: &Op) -> bool {
    matches!(op, Op::Lock { .. } | Op::Select { lock: true, .. } | Op::Fixed { .. })
}

/// Whether an opened value of an encrypted field may stand in the answer.
fn opens(program: &Program) -> bool {
    // A reply from the slots may hold what a fill opened.
    let opened = program.trips.iter().flat_map(|trip| &trip.fills).any(|(_, source)| has_open(source));
    reads(&program.reply, opened)
}

fn has_open(source: &Source) -> bool {
    match source {
        Source::Open { .. } => true,
        Source::Math { left, right, .. } => has_open(left) || has_open(right),
        Source::Items { of, .. } | Source::NoNulls { of } | Source::Repeat { of, .. } => has_open(of),
        Source::Document { of, .. } | Source::Cells { of, .. } => has_open(of),
        Source::Seal { .. }
        | Source::Blind { .. }
        | Source::BlindAll { .. }
        | Source::SortKey { .. }
        | Source::Const(_)
        | Source::Slot(_)
        | Source::Arg { .. }
        | Source::Now
        | Source::Tenant
        | Source::Actor
        | Source::Caller(_)
        | Source::Prior { .. }
        | Source::Priors { .. }
        | Source::Changed { .. }
        | Source::NewKey { .. } => false,
    }
}

fn reads(reply: &Reply, opened: bool) -> bool {
    match reply {
        Reply::Nothing => false,
        Reply::Slot(_) | Reply::Document { .. } => opened,
        Reply::Row { cols, .. } | Reply::Rows { cols, .. } | Reply::Page { cols, .. } | Reply::Groups { cols, .. } => {
            cols.iter().any(|col| col.sealed.is_some())
        }
        Reply::Column { col, .. } => col.sealed.is_some(),
        Reply::Object(items) => items.iter().any(|(_, inner)| reads(inner, opened)),
        Reply::List(items) => items.iter().any(|inner| reads(inner, opened)),
    }
}
