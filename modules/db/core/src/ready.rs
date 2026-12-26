//! A plan made ready for requests: every variant compiled, the first one prepared
//! by the driver at startup, the others on their first use.

use std::sync::OnceLock;

use crate::datum::Datum;
use crate::driver::{Driver, Fault};
use crate::op::Op;
use crate::own_values::Statement;
use crate::error::{Error, Res};
use crate::fill::walk;
use crate::model::Catalog;
use crate::plan::Plan;
use crate::program::Program;

/// One compiled variant, with the driver's prepared form of each statement.
pub struct Variant<D: Driver> {
    pub program: Program,
    /// The statements of the program as the driver gets them. Index as `program.ops`.
    pub(crate) statements: Box<[Statement]>,
    /// Filled on the first use. Index = place in `program.ops`.
    pub prepared: Box<[OnceLock<D::Prepared>]>,
}

pub struct Ready<D: Driver> {
    pub name: Box<str>,
    /// The `optional(...)` conditions: the argument and its path. Bit k of the
    /// variant number is set when the k-th of them is None.
    pub givens: Box<[(u16, Box<[u16]>)]>,
    pub variants: Box<[Variant<D>]>,
}

impl<D: Driver> Variant<D> {
    pub(crate) fn new(program: Program) -> Self {
        let prepared = (0..program.ops.len()).map(|_| OnceLock::new()).collect();
        let statements = program.ops.iter().map(Statement::new).collect();
        Self { program, statements, prepared }
    }
}

/// Checks the plan, compiles each variant and prepares the first.
pub fn build<D: Driver>(driver: &D, cat: &Catalog, plan: &Plan) -> Res<Ready<D>> {
    let given_count = crate::check_plan::check(cat, plan)?;
    let needed = crate::needed::fields(plan);
    let (first, givens) = crate::compile::compile(cat, plan, &needed, 0)?;
    if givens.len() != given_count {
        return Err(Error::new(
            format!("compile_plan: plan \"{}\"", plan.name),
            "internal: the number of optional(...) conditions does not match the check",
        ));
    }
    let mut variants = Vec::with_capacity(1 << givens.len());
    variants.push(Variant::new(first));
    for mask in 1..(1_u64 << givens.len()) {
        let (program, _) = crate::compile::compile(cat, plan, &needed, mask)?;
        variants.push(Variant::new(program));
    }
    let first = &variants[0];
    for (index, statement) in first.statements.iter().enumerate() {
        let prepared = driver.prepare(cat, &statement.op).map_err(|message| {
            Error::new(
                format!("prepare: plan \"{}\"", plan.name),
                format!("{message} (statement {index}: {})", describe(&statement.op)),
            )
        })?;
        if let Some(cell) = first.prepared.get(index) {
            let _ = cell.set(prepared);
        }
    }
    Ok(Ready {
        name: plan.name.clone(),
        givens: givens.into_boxed_slice(),
        variants: variants.into_boxed_slice(),
    })
}

impl<D: Driver> Ready<D> {
    /// A program that no plan was compiled into, prepared now.
    pub(crate) fn of_program(driver: &D, program: Program) -> Result<Self, String> {
        let name = program.name.clone();
        let variant = Variant::new(program);
        for (cell, statement) in variant.prepared.iter().zip(&variant.statements) {
            // A fixed statement reads no table of a catalog.
            let _ = cell.set(driver.prepare(&Catalog::default(), &statement.op)?);
        }
        Ok(Self { name, givens: Box::default(), variants: Box::new([variant]) })
    }

    /// The variant for these arguments: which optional arguments are None.
    pub fn variant_for(&self, args: &[Datum]) -> Result<usize, Fault> {
        let mut mask = 0_usize;
        for (bit, (arg, path)) in self.givens.iter().enumerate() {
            if walk(args, *arg, path)?.is_null() {
                mask |= 1 << bit;
            }
        }
        Ok(mask)
    }

    /// The variant with that number, or a broken call.
    pub fn variant(&self, number: usize) -> Result<&Variant<D>, Fault> {
        self.variants
            .get(number)
            .ok_or_else(|| Fault::Broken(format!("no variant {number} of {}", self.name)))
    }

    /// The prepared statement `op` of a variant. The driver prepares it on the
    /// first use; the answer is kept for every later call.
    pub fn prepared<'s>(
        &'s self,
        driver: &D,
        cat: &Catalog,
        variant: usize,
        op: usize,
    ) -> Result<&'s D::Prepared, Fault> {
        let found = self.variant(variant)?;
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
