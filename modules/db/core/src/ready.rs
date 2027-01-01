//! A plan made ready for requests: every variant compiled, the first of each
//! prepared by the driver at startup, the others on their first use.
//!
//! The variants stand in blocks of `1 << givens` programs, one for each way the
//! `optional(...)` can be. Block 0 has no rule of `only`. A plan that a rule
//! touches has one more block for each rule set, and for each union of sets, and
//! one more for a call without the caller.

use std::sync::OnceLock;

use crate::audit::Audit;
use crate::cache::{Keep, PlanTables};
use crate::datum::Datum;
use crate::driver::{Driver, Fault};
use crate::error::{Error, Res};
use crate::fill::walk;
use crate::model::Catalog;
use crate::op::Op;
use crate::own_values::Statement;
use crate::plan::Plan;
use crate::program::Program;
use crate::restrict::{restrict, Restricted};
use crate::rules::{Rights, Rules, READS_TENANT};
use crate::together::Together;
use crate::variants::{Picked, Recipe, Variants};

/// The most programs of one load: the plans of one owner on one entry.
pub const MAX_PROGRAMS: usize = 4_096;
/// The most different rule sets (and unions of them) that one plan may meet.
pub const MAX_RULE_BLOCKS: usize = 64;

/// One compiled variant, with the driver's prepared form of each statement.
pub struct Variant<D: Driver> {
    pub program: Program,
    /// The statements of the program as the driver gets them. Index as `program.ops`.
    pub(crate) statements: Box<[Statement]>,
    /// Filled on the first use. Index = place in `program.ops`.
    pub prepared: Box<[OnceLock<D::Prepared>]>,
    /// The reads that may go as one statement.
    pub(crate) together: Option<Together<D>>,
    /// In a program that writes: the reads behind the last write of a trip.
    pub(crate) tails: Box<[Together<D>]>,
    print: OnceLock<[u8; 32]>,
}

/// A program names tables and fields by number, so the models stand in its name
/// too: a release that renames a column must not be given the old answers.
fn print_of(catalog: &Catalog, program: &Program) -> [u8; 32] {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(env!("CARGO_PKG_VERSION").as_bytes());
    hash.update(format!("{:?}", catalog.models).as_bytes());
    hash.update(format!("{program:?}").as_bytes());
    hash.finish().as_ref().try_into().unwrap_or_default()
}

/// The variants of one set of rules.
struct Block {
    mask: u64,
    /// The values of the caller that the rules read.
    reads: u8,
    start: usize,
    /// For a call that lacks one of them. Set when `reads` is not 0.
    nobody: Option<usize>,
}

pub struct Ready<D: Driver> {
    pub name: Box<str>,
    /// The `optional(...)` conditions: the argument and its path. Bit k of the
    /// variant number is set when the k-th of them is None.
    pub givens: Box<[(u16, Box<[u16]>)]>,
    pub variants: Variants<D>,
    /// What the plan reads and writes, for the cache.
    pub(crate) tables: PlanTables,
    /// Set by `@cached`.
    pub(crate) keep: Option<Keep>,
    /// The rules that touch the plan; 0 for a plan that no rule changes.
    relevant: u64,
    blocks: Box<[Block]>,
}

impl<D: Driver> Variant<D> {
    /// The name of the statements and the reply of a variant, the same in every
    /// process of the same release: the shared cache is keyed by it.
    pub(crate) fn print(&self, catalog: &Catalog) -> &[u8; 32] {
        self.print.get_or_init(|| print_of(catalog, &self.program))
    }

    pub(crate) fn new(program: Program) -> Self {
        let prepared = (0..program.ops.len()).map(|_| OnceLock::new()).collect();
        let statements = program.ops.iter().map(Statement::new).collect();
        let together = Together::of(&program);
        let tails = Together::tails(&program);
        Self { program, statements, prepared, together, tails, print: OnceLock::new() }
    }
}

/// Every mask that a call of one or more sets can ask for.
fn masks(rules: &Rules, relevant: u64) -> Option<Vec<u64>> {
    let mut found: Vec<u64> = Vec::new();
    for set in &rules.sets {
        let set = set & relevant;
        if set == 0 {
            continue;
        }
        let mut next = vec![set];
        next.extend(found.iter().map(|known| known | set));
        for mask in next {
            if !found.contains(&mask) {
                found.push(mask);
            }
        }
        if found.len() > MAX_RULE_BLOCKS {
            return None;
        }
    }
    Some(found)
}

/// Checks the plan, compiles each variant and prepares the first of each block.
/// `room` is how many programs the load may still make.
pub fn build<D: Driver>(
    driver: &D,
    cat: &Catalog,
    plan: &Plan,
    rules: &Rules,
    audit: Option<&Audit>,
    room: &mut usize,
) -> Res<Ready<D>> {
    let opens = audit.filter(|audit| audit.writes(plan)).map(|audit| std::sync::Arc::clone(&audit.run));
    let fail = |at: &str, message: String| Error::new(format!("{at}: plan \"{}\"", plan.name), message);
    let given_count = crate::check_plan::check(cat, plan)?;
    // With every rule at once: what any set cannot carry is refused here.
    let relevant = restrict(cat, plan, rules, rules.all(), false).map_err(|why| fail("only", why))?.applied;
    let masks = masks(rules, relevant).ok_or_else(|| {
        fail("only", format!("more than {MAX_RULE_BLOCKS} different sets of rules meet it; use fewer permissions with only, or split the function"))
    })?;
    let mut variants: Variants<D> = Variants::new(given_count);
    let mut givens = Vec::new();
    let mut block = |mask: u64, nobody: bool, variants: &mut Variants<D>| -> Res<usize> {
        let Restricted { plan: ruled, mut extras, .. } =
            restrict(cat, plan, rules, mask, nobody).map_err(|why| fail("only", why))?;
        extras.views = rules.views.clone();
        let needed = crate::needed::fields(&ruled);
        let start = variants.next();
        let all = (1_usize << given_count) - 1;
        let masks: Vec<usize> = if variants.lazy() { vec![0, all] } else { (0..=all).collect() };
        *room = room.checked_sub(masks.len()).ok_or_else(|| {
            fail("compile_plan", format!("more than {MAX_PROGRAMS} programs in this database; use fewer rule sets or optional(...)"))
        })?;
        let mut made = Vec::with_capacity(masks.len());
        for optional in masks {
            let (program, found) = crate::compile::compile_linked(cat, &ruled, &needed, optional as u64, &extras, opens.as_deref(), driver.locks_while_reading())?;
            if optional == 0 {
                if found.len() != given_count {
                    return Err(fail("compile_plan", "internal: the number of optional(...) conditions does not match the check".into()));
                }
                givens = found;
            }
            let variant = Variant::new(program);
            // The first of each block is prepared now, so a driver refuses at startup.
            if optional == 0 || variants.lazy() {
                prepare(driver, cat, &variant).map_err(|why| fail("prepare", why))?;
            }
            made.push((optional, variant));
        }
        let one_lock = driver.locks_while_reading();
        variants.block(made, Recipe { plan: ruled, needed, extras, opens: opens.clone(), one_lock });
        Ok(start)
    };
    block(0, false, &mut variants)?;
    let mut blocks = Vec::with_capacity(masks.len());
    for mask in masks {
        let reads = rules.reads_of(mask);
        let start = block(mask, false, &mut variants)?;
        let nobody = if reads == 0 { None } else { Some(block(mask, true, &mut variants)?) };
        blocks.push(Block { mask, reads, start, nobody });
    }
    Ok(Ready {
        name: plan.name.clone(),
        givens: givens.into_boxed_slice(),
        variants,
        tables: PlanTables::default(),
        keep: None,
        relevant,
        blocks: blocks.into_boxed_slice(),
    })
}

/// Prepares every statement of a variant now, so a driver refuses at startup.
fn prepare<D: Driver>(driver: &D, cat: &Catalog, variant: &Variant<D>) -> Result<(), String> {
    for together in variant.together.iter().chain(variant.tails.iter()) {
        let _ = together.prepared(driver, cat);
    }
    for (index, statement) in variant.statements.iter().enumerate() {
        let prepared = driver
            .prepare(cat, &statement.op)
            .map_err(|message| format!("{message} (statement {index}: {})", describe(&statement.op)))?;
        if let Some(cell) = variant.prepared.get(index) {
            let _ = cell.set(prepared);
        }
    }
    Ok(())
}

impl<D: Driver> Ready<D> {
    /// A program that no plan was compiled into, prepared now.
    pub(crate) fn of_program(driver: &D, program: Program) -> Result<Self, String> {
        let name = program.name.clone();
        let variant = Variant::new(program);
        // A fixed statement reads no table of a catalog.
        prepare(driver, &Catalog::default(), &variant)?;
        let tables = PlanTables::default();
        let mut variants = Variants::new(0);
        let plan = Plan { name: name.clone(), steps: Vec::new(), answer: crate::plan::Answer::Nothing };
        variants.block(vec![(0, variant)], Recipe { plan, needed: Vec::new(), extras: crate::compile::Extras::default(), opens: None, one_lock: false });
        Ok(Self { name, givens: Box::default(), variants, tables, keep: None, relevant: 0, blocks: Box::default() })
    }

    /// The place in a block for these arguments: which optional arguments are None.
    pub fn variant_for(&self, args: &[Datum]) -> Result<usize, Fault> {
        let mut mask = 0_usize;
        for (bit, (arg, path)) in self.givens.iter().enumerate() {
            if walk(args, *arg, path)?.is_null() {
                mask |= 1 << bit;
            }
        }
        Ok(mask)
    }

    /// The variant for these arguments and this caller. `sets` is the mask of
    /// each rule set of the database. A plan that rules touch is never run for a
    /// call whose rules are unknown: that is an error.
    pub fn pick(&self, args: &[Datum], sets: &[u64], rights: &Rights, tenant: &Datum) -> Result<usize, Fault> {
        let broken = |why: &str| Fault::Broken(format!("{}: {why}", self.name));
        let given = self.variant_for(args)?;
        let start = match rights {
            Rights::Unruled => 0,
            Rights::Absent if self.relevant == 0 => 0,
            Rights::Absent => return Err(broken("this call gave no item for the rules, and rules of only count for it")),
            Rights::Caller(caller) => {
                let mut asked = 0;
                for number in &caller.sets {
                    asked |= sets.get(usize::from(*number)).ok_or_else(|| broken("unknown rule set"))?;
                }
                match asked & self.relevant {
                    0 => 0,
                    mask => {
                        let block = self
                            .blocks
                            .iter()
                            .find(|block| block.mask == mask)
                            .ok_or_else(|| broken("the plan was not compiled for these rule sets"))?;
                        let no_user = !matches!(&caller.user, Datum::Text(user) if !user.is_empty());
                        // Without a user nothing of the caller counts, also not an empty
                        // list of permissions: `~in_(user.permissions)` would give every row.
                        let missing = (block.reads != 0 && no_user)
                            || (block.reads & READS_TENANT != 0 && tenant.is_null());
                        match (missing, block.nobody) {
                            (false, _) => block.start,
                            (true, Some(nobody)) => nobody,
                            (true, None) => return Err(broken("no variant for a call without the caller")),
                        }
                    }
                }
            }
        };
        Ok(start + given)
    }

    /// The variant with that number, or a broken call.
    pub fn variant(&self, cat: &Catalog, number: usize) -> Result<Picked<'_, D>, Fault> {
        self.variants.get(number, cat, &self.name)
    }

    /// The prepared statement `op` of a variant. The driver prepares it on the
    /// first use; the answer is kept for every later call.
    pub fn prepared<'s>(
        &self,
        driver: &D,
        cat: &Catalog,
        found: &'s Variant<D>,
        op: usize,
    ) -> Result<&'s D::Prepared, Fault> {
        let cell = found
            .prepared
            .get(op)
            .ok_or_else(|| Fault::Broken(format!("no statement {op} in {}", self.name)))?;
        if let Some(ready) = cell.get() {
            return Ok(ready);
        }
        let Some(statement) = found.statements.get(op) else {
            return Err(Fault::Broken("the statement is missing".into()));
        };
        let prepared = driver
            .prepare(cat, &statement.op)
            .map_err(|message| Fault::Broken(format!("prepare failed: {message}")))?;
        let _ = cell.set(prepared);
        cell.get()
            .ok_or_else(|| Fault::Broken("the prepared statement was lost".into()))
    }
}

/// The kind of a statement, for the messages of the startup.
fn describe(op: &Op) -> &'static str {
    match op {
        Op::Select { .. } => "select",
        Op::Lock { .. } => "lock",
        Op::Counts { .. } => "count",
        Op::Group { .. } => "group",
        Op::Page { .. } => "page",
        Op::Insert { .. } => "insert",
        Op::InsertMany { .. } => "insert many",
        Op::Update { .. } => "update",
        Op::UpdateMany { .. } => "update many",
        Op::Delete { .. } => "delete",
        Op::Take { .. } => "take",
        Op::Fixed { .. } => "fixed SQL",
        Op::Upsert { .. } => "put",
    }
}

#[cfg(test)]
mod print_tests {
    use super::*;
    use crate::model::{Field, FieldId, Kind, Model};
    use crate::program::Reply;

    fn catalog(table: &str, column: &str) -> Catalog {
        let field = Field {
            name: column.into(),
            kind: Kind::Bool,
            nullable: false,
            made: None,
            default: None,
            refers: None,
            encrypted: false,
            searchable: false,
            shape: None,
            max_bytes: 0,
        };
        let model = Model {
            name: "Task".into(),
            table: table.into(),
            fields: vec![field],
            key: FieldId(0),
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        };
        Catalog { models: vec![model] }
    }

    #[test]
    fn a_renamed_table_or_column_gives_another_name() {
        let program = Program {
            name: "open".into(),
            ops: Vec::new(),
            trips: Vec::new(),
            slots: 0,
            writes: false,
            tenant: false,
            single: true,
            cursors: Vec::new(),
            reply: Reply::Nothing,
        };
        let one = print_of(&catalog("task", "done"), &program);
        assert_eq!(one, print_of(&catalog("task", "done"), &program));
        assert_ne!(one, print_of(&catalog("task", "archived"), &program));
        assert_ne!(one, print_of(&catalog("chore", "done"), &program));
    }
}
