//! Turns a checked plan into a [`Program`]: flat statements in trips, with every
//! rule of the engine already inside them. This file holds the state of the
//! compiler and the trip rules; the steps and the conditions are in the other
//! `compile_*` files.

use crate::model::Kind;
use crate::program::Check;
use crate::datum::Datum;
use crate::driver::Habits;
use crate::op::{Filter, Op, Put, Slot};
use crate::error::{Error, Res};
use crate::failure::Failure;
use crate::model::{Catalog, FieldId, ModelId};
use crate::plan::{Answer, Cond, Plan, Refusal};
pub use crate::compile_after::After;
use crate::compile_after::Key;
use crate::program::{Expect, Gate, Need, Program, Reply, Source, Trip, DEFAULT_ROWS, MAX_OPS, MAX_SLOTS};

/// One `optional(...)`: the argument and the path to its value.
pub type Given = (u16, Box<[u16]>);

/// One variant of a plan, as compiled.
pub type Compiled = (Program, Vec<Given>);

/// Where a step left its result: the statement, the column of a count, the
/// columns of a row or of a page, and what kind of answer it gives.
#[derive(Clone, Debug)]
pub struct Produced {
    pub op: usize,
    pub column: u16,
    pub cols: Vec<FieldId>,
    pub shape: Shape,
    /// The order columns of a page, for the cursor.
    pub cursor: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    One,
    Many,
    Count,
    Page { size: Slot },
    Groups,
    /// The number of rows that a `change` or a `remove` changed.
    Changed,
    /// The row of a `put`; its last column says whether it is new.
    Put,
    Nothing,
}

/// The trip that is being filled. It closes when a statement needs an earlier
/// result of its own trip, or when a check or an expectation ends it.
#[derive(Debug, Default)]
pub struct Open {
    pub start: usize,
    pub fills: Vec<(Slot, Source)>,
    pub expects: Vec<Expect>,
    pub gates: Vec<(Gate, Refusal)>,
    pub checks: Vec<Check>,
}

pub struct Build<'a> {
    pub cat: &'a Catalog,
    pub plan: &'a Plan,
    pub needed: &'a [Vec<FieldId>],
    /// Bit k set: the k-th `optional(...)` is None, so it is left out.
    pub mask: u64,
    /// The arguments of the `optional(...)` conditions, in order.
    pub givens: Vec<Given>,
    pub given_seen: usize,
    pub ops: Vec<Op>,
    /// The trip of each statement.
    pub op_trip: Vec<usize>,
    pub trips: Vec<Trip>,
    /// The source of each slot: slot k is `sources[k]`.
    pub sources: Vec<Source>,
    /// The kind of field that each slot is for, where it is for one.
    kinds: Vec<Option<Kind>>,
    pub open: Open,
    pub produced: Vec<Option<Produced>>,
    /// The last statement that wrote each model.
    pub last_write: Vec<Option<usize>>,
    /// The open `Counts` of each model, which further counts can join.
    pub counts: Vec<Option<usize>>,
    /// The conditions of `only` on rows that a written link points to.
    pub links: &'a [(ModelId, Cond)],
    /// The rules on the rows that the plan writes.
    pub after: &'a [After],
    /// [`Extras::views`].
    pub(crate) views: &'a [View],
    /// The rows that such a rule is asked about when every step has run. With the
    /// `change` that names its row: when it changed none, the row may be one that the
    /// caller cannot see, and nothing may say that it is there.
    pub(crate) written: Vec<(ModelId, Key, Option<usize>)>,
    /// The list of an `add(..., each=...)` while its values are read.
    pub item: Option<Source>,
    pub tenant_used: bool,
    /// The condition being compiled stands under an odd number of `not`.
    pub odd_not: bool,
    /// The model of the step being compiled, for the kinds of its fields.
    pub model_now: Option<ModelId>,
    /// The cursor arguments of the pages, one for each page.
    pub cursors: Vec<crate::program::CursorSpec>,
    /// The pages with a sealed cursor, by the number of their step.
    pub(crate) sealed: Vec<(u16, std::sync::Arc<crate::program::Hidden>)>,
    /// `one_lock` is for [`crate::compile_lock`].
    pub habits: Habits,
}

impl<'a> Build<'a> {
    #[must_use]
    pub fn new(cat: &'a Catalog, plan: &'a Plan, needed: &'a [Vec<FieldId>], mask: u64) -> Self {
        Self {
            cat,
            plan,
            needed,
            mask,
            givens: Vec::new(),
            given_seen: 0,
            ops: Vec::new(),
            op_trip: Vec::new(),
            trips: Vec::new(),
            sources: Vec::new(),
            kinds: Vec::new(),
            open: Open::default(),
            produced: vec![None; plan.steps.len()],
            last_write: vec![None; cat.models.len()],
            counts: vec![None; cat.models.len()],
            links: &[],
            after: &[],
            views: &[],
            written: Vec::new(),
            item: None,
            tenant_used: false,
            odd_not: false,
            model_now: None,
            cursors: Vec::new(),
            sealed: Vec::new(),
            habits: Habits::default(),
        }
    }

    pub fn fail(&self, message: impl Into<String>) -> Error {
        Error::new(format!("compile_plan: plan \"{}\"", self.plan.name), message)
    }

    pub fn model(&self, id: ModelId) -> Res<&'a crate::model::Model> {
        self.cat
            .models
            .get(usize::from(id.0))
            .ok_or_else(|| self.fail(format!("model {} does not exist", id.0)))
    }

    pub fn field(&self, model: ModelId, id: FieldId) -> Res<&'a crate::model::Field> {
        self.model(model)?
            .fields
            .get(usize::from(id.0))
            .ok_or_else(|| self.fail(format!("field {} does not exist", id.0)))
    }

    /// The name of a field, for the messages of expectations.
    pub fn field_name(&self, model: ModelId, id: FieldId) -> Res<String> {
        Ok(self.field(model, id)?.name.to_string())
    }

    /// The result of an earlier step. The checks made sure it exists.
    pub fn produced_of(&self, step: u16) -> Res<Produced> {
        self.produced
            .get(usize::from(step))
            .and_then(Option::as_ref)
            .cloned()
            .ok_or_else(|| self.fail(format!("step {step} gives no result to read")))
    }

    /// A slot that holds the value from `src`. The same source shares one slot.
    /// If the source reads a statement of the open trip, that trip closes first.
    pub fn slot(&mut self, src: Source) -> Slot {
        self.slot_for(src, None)
    }

    /// Two values share one slot only when they come from one place and go into
    /// fields of one kind: a statement binds each of its values with one kind,
    /// so `None` written to a text and to a time are two values.
    pub fn slot_for(&mut self, src: Source, kind: Option<Kind>) -> Slot {
        let same = self.sources.iter().zip(&self.kinds).position(|(known, held)| *known == src && *held == kind);
        if let Some(index) = same {
            return Slot(index as u16);
        }
        if self.reads_open(&src) {
            self.close();
        }
        let slot = Slot(self.sources.len() as u16);
        self.sources.push(src.clone());
        self.kinds.push(kind);
        self.open.fills.push((slot, src));
        if let Some(kind @ (Kind::Int | Kind::Duration)) = kind
            && self.cat.has_durations()
        {
            self.open.checks.push(Check::Unmixed(slot, kind));
        }
        slot
    }

    /// A whole number of the engine, such as a limit, in a slot.
    pub fn constant(&mut self, datum: Datum) -> Slot {
        self.slot_for(Source::Const(datum), Some(Kind::Int))
    }

    /// A slot for a value that holds a list of `like` length: each row gets it.
    pub fn lift(&mut self, src: Source, like: Option<Slot>, kind: Option<Kind>) -> Slot {
        let src = match like {
            Some(list) => Source::Repeat {
                of: Box::new(src),
                like: list,
            },
            None => src,
        };
        self.slot_for(src, kind)
    }

    fn reads_open(&self, src: &Source) -> bool {
        match src {
            Source::Prior { op, .. } | Source::Priors { op, .. } | Source::Changed { op } => self.op_trip.get(*op) == Some(&self.trips.len()),
            Source::Math { left, right, .. } => self.reads_open(left) || self.reads_open(right),
            Source::Items { of, .. }
            | Source::Repeat { of, .. }
            | Source::Document { of, .. }
            | Source::Cells { of, .. }
            | Source::Blind { of, .. }
            | Source::BlindAll { of, .. }
            | Source::SortKey { of, .. }
            | Source::NoNulls { of } => self.reads_open(of),
            Source::Seal { of, key, .. } | Source::Open { of, key, .. } => self.reads_open(of) || self.reads_open(key),
            // `NewKey` reads only slots that are filled before it is.
            Source::Const(_) | Source::Slot(_) | Source::Arg { .. } | Source::Now | Source::Tenant | Source::Actor | Source::Caller(_) | Source::NewKey { .. } => false,
        }
    }

    /// Ends the open trip. An empty one is not kept.
    pub fn close(&mut self) {
        let next = self.ops.len();
        let open = std::mem::take(&mut self.open);
        self.open.start = next;
        if open.fills.is_empty()
            && open.expects.is_empty()
            && open.gates.is_empty()
            && open.checks.is_empty()
            && open.start == next
        {
            return;
        }
        self.trips.push(Trip {
            fills: open.fills,
            ops: open.start..next,
            expects: open.expects,
            gates: open.gates,
            checks: open.checks,
            late: Vec::new(),
        });
    }

    /// Adds a statement to the open trip. A write marks its model.
    pub fn push_op(&mut self, op: Op, writes: Option<ModelId>) -> usize {
        let index = self.ops.len();
        if let Some(model) = writes
            && let Some(last) = self.last_write.get_mut(usize::from(model.0))
        {
            *last = Some(index);
        }
        self.ops.push(op);
        self.op_trip.push(self.trips.len());
        index
    }

    /// A lock. The same lock twice in one transaction is one lock, if no write to
    /// its model came in between: the rows it holds are still the same.
    pub fn lock(&mut self, model: ModelId, filter: Filter) {
        if !crate::compile_lock::held(self, model, &filter) {
            self.push_op(Op::Lock { model, filter }, None);
        }
        self.locked(model);
    }

    /// A count after a lock must not join a count from before it: the lock may
    /// have changed the rows that the older count saw.
    pub(crate) fn locked(&mut self, model: ModelId) {
        if let Some(entry) = self.counts.get_mut(usize::from(model.0)) {
            *entry = None;
        }
    }

    /// The value of the slot must have the kind of a field once its trip has filled it.
    pub fn typed(&mut self, slot: Slot, kind: Kind) {
        let check = Check::Kind(slot, kind);
        if !self.open.checks.contains(&check) {
            self.open.checks.push(check);
        }
    }

    /// The slot, or each item of its list, holds at most `max` bytes.
    pub fn bytes_slot(&mut self, slot: Slot, max: u32) {
        let check = Check::Bytes(slot, max);
        if !self.open.checks.contains(&check) {
            self.open.checks.push(check);
        }
    }

    /// The slot must hold a search text within the limits.
    pub fn search_slot(&mut self, slot: Slot) {
        let check = Check::Search(slot);
        if !self.open.checks.contains(&check) {
            self.open.checks.push(check);
        }
    }

    /// The slot must hold a whole number from `low` to `high` once its trip has filled it.
    pub fn range_slot(&mut self, slot: Slot, low: i64, high: i64, what: &'static str) {
        let check = Check::Range { slot, low, high, what };
        if !self.open.checks.contains(&check) {
            self.open.checks.push(check);
        }
    }

    /// An expectation on the rows of a statement. The trip closes after it.
    pub fn must(&mut self, op: usize, need: Need, fail: Failure) {
        self.open.expects.push(Expect { op, need, fail });
        self.close();
    }

    /// The statement must give rows or a count; it is checked with its trip.
    pub fn expect(&mut self, op: usize, need: Need, fail: Failure) {
        self.open.expects.push(Expect { op, need, fail });
    }

    /// Ends the compile: closes the open trip, checks the limits, and builds the
    /// program with its flags.
    pub fn finish(mut self, reply: Reply) -> Res<Compiled> {
        self.close();
        if self.sources.len() > MAX_SLOTS {
            return Err(self.fail(format!(
                "{} values; the limit is {MAX_SLOTS}; split the function",
                self.sources.len()
            )));
        }
        if self.ops.len() > MAX_OPS {
            return Err(self.fail(format!(
                "{} statements; the limit is {MAX_OPS}; split the function",
                self.ops.len()
            )));
        }
        let writes = self.ops.iter().any(is_write);
        let trips = std::mem::take(&mut self.trips);
        self.trips = if writes {
            crate::trips::join_after_writes(trips, &self.ops)
        } else {
            crate::trips::join(trips)
        };
        let single = self.ops.len() == 1
            && self.trips.len() == 1
            && !writes
            && self.trips[0].gates.is_empty();
        let program = Program {
            name: self.plan.name.clone(),
            ops: self.ops,
            trips: self.trips,
            slots: self.sources.len(),
            writes,
            tenant: self.tenant_used,
            single,
            cursors: self.cursors,
            reply,
        };
        Ok((program, self.givens))
    }

    /// The reply of the answer, from the results of the steps.
    pub fn answer(&mut self, answer: &Answer) -> Res<Reply> {
        crate::compile_step::reply(self, answer)
    }
}

/// Statements that change rows, or hold them.
#[must_use]
pub fn is_write(op: &Op) -> bool {
    matches!(
        op,
        Op::Insert { .. }
            | Op::InsertMany { .. }
            | Op::Update { .. }
            | Op::UpdateMany { .. }
            | Op::Delete { .. }
            | Op::Lock { .. }
            | Op::Select { lock: true, .. }
            | Op::Take { .. }
            | Op::Upsert { .. }
            | Op::Fixed { writes: true, .. }
    )
}

/// The slots of the plain values of a write, for the owned rules.
#[must_use]
pub fn slots_of(puts: &[(FieldId, Put)]) -> Vec<(FieldId, Slot)> {
    puts.iter()
        .filter_map(|(field, put)| match put {
            Put::Slot(slot) => Some((*field, *slot)),
            Put::Column(_) | Put::Clock(_) | Put::Math { .. } => None,
        })
        .collect()
}

/// Compiles one variant of the plan: the `mask` says which `optional(...)` are left out.
pub fn compile(cat: &Catalog, plan: &Plan, needed: &[Vec<FieldId>], mask: u64) -> Res<Compiled> {
    compile_linked(cat, plan, needed, mask, &Extras::default(), None, Habits::default())
}

/// What the rules of `only` add to a plan beside the conditions of its steps.
#[derive(Clone, Debug, Default)]
pub struct Extras {
    /// The conditions on the rows that a written link may point to. The compiler
    /// adds them to the owner check of the link.
    pub links: Vec<(ModelId, Cond)>,
    /// At most one for each model.
    pub after: Vec<After>,
    /// The item classes that routes written in Python promise for a page.
    pub views: Views,
}

/// The name and the field names of each such class.
pub type Views = std::sync::Arc<[View]>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub name: Box<str>,
    pub fields: Box<[Box<str>]>,
}

/// [`compile`] with the parts of the rules of `only`.
pub fn compile_linked(
    cat: &Catalog,
    plan: &Plan,
    needed: &[Vec<FieldId>],
    mask: u64,
    extras: &Extras,
    opens: Option<&str>,
    habits: Habits,
) -> Res<Compiled> {
    let mut needed = needed.to_vec();
    crate::needed::with_keys(cat, plan, &mut needed);
    let needed = needed.as_slice();
    let mut build = Build::new(cat, plan, needed, mask);
    build.links = &extras.links;
    build.after = &extras.after;
    build.views = &extras.views;
    build.habits = habits;
    if let Some(sql) = opens {
        // In the first trip, so it costs a statement and no trip.
        let actor = build.slot(Source::Actor);
        let op = Op::Fixed { sql: sql.into(), params: vec![actor], columns: 1, writes: true };
        build.push_op(op, None);
    }
    for (index, step) in plan.steps.iter().enumerate() {
        crate::compile_step::step(&mut build, index, step)?;
    }
    build.ask_after()?;
    let reply = build.answer(&plan.answer)?;
    build.finish(reply)
}

/// The most rows of a read without a limit: one more is fetched to see the cut.
#[must_use]
pub const fn default_limit() -> i64 {
    DEFAULT_ROWS + 1
}

/// The cap of the default read, as a number of rows.
#[must_use]
pub const fn default_cap() -> usize {
    DEFAULT_ROWS as usize
}

/// The message of a read that is cut by its default limit.
#[must_use]
pub fn too_many(cap: usize) -> Failure {
    Failure::Refused(Refusal {
        code: "E_VALIDATION".into(),
        message: format!("more than {cap} rows; add limit=, or read them in pages with page(...)").into(),
    })
}
