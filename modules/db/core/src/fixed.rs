//! `db.fixed/1`: SQL of one database that is a constant of a module (vectors,
//! geometry). It becomes a plan of one statement, so transactions, limits,
//! retries and faults are those of every other plan.

use ring::digest::{SHA256, digest};

use crate::driver::Driver;
use crate::error::{Error, Res};
use crate::fixed_text::{self, Text};
use crate::model::Kind;
use crate::op::{Op, Slot};
use crate::program::{Col, Name, Program, Reply, Source, Trip};
use crate::ready::Ready;

/// One statement as the module sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    /// The kinds of the columns of the answer. With none, the answer is the
    /// number of rows that were written.
    pub kinds: Vec<Kind>,
    /// The rows belong to a tenant: the text holds `:tenant`.
    pub tenant: bool,
}

/// A change of the schema that a module needs for its fixed SQL. The migration
/// shows it and applies it once, records it by name and digest, and refuses a
/// record whose digest differs: a step is never changed in silence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DdlStep {
    /// The module.
    pub owner: String,
    pub name: String,
    pub sql: String,
    /// sha256 of `sql`, in hexadecimal.
    pub digest: String,
    /// A step that can run again: it is applied while this question answers
    /// false, and it is not recorded.
    pub check: Option<String>,
}

impl DdlStep {
    #[must_use]
    pub fn new(owner: &str, name: &str, sql: &str) -> Self {
        let digest = digest(&SHA256, sql.as_bytes()).as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
        Self { owner: owner.into(), name: name.into(), sql: sql.into(), digest, check: None }
    }
}

/// The program of a checked text: its parameters are the arguments of a run.
fn program(name: String, text: Text, statement: &Statement) -> Program {
    let mut fills: Vec<(Slot, Source)> = (0..text.params)
        .map(|arg| (Slot(arg), Source::Arg { arg, path: Box::default() }))
        .collect();
    if statement.tenant {
        fills.push((Slot(text.params), Source::Tenant));
    }
    let count = Slot(u16::try_from(fills.len()).unwrap_or(u16::MAX));
    let params = fills.iter().map(|(slot, _)| *slot).collect();
    let writes = text.writes;
    let op = Op::Fixed {
        sql: text.sql.into(),
        params,
        columns: u16::try_from(statement.kinds.len()).unwrap_or(u16::MAX),
        writes,
    };
    let trip = |fills, ops| Trip { fills, ops, expects: Vec::new(), gates: Vec::new(), checks: Vec::new(), late: Vec::new() };
    let mut trips = vec![trip(fills, 0..1)];
    let mut slots = usize::from(count.0);
    let reply = if statement.kinds.is_empty() {
        // The number is known only after the statement.
        trips.push(trip(vec![(count, Source::Changed { op: 0 })], 1..1));
        slots += 1;
        Reply::Slot(count)
    } else {
        let cols = (0..statement.kinds.len())
            .filter_map(|at| u16::try_from(at).ok())
            .map(|column| Col { name: Name::new(&format!("c{column}")), column, shape: None, sealed: None, span: false, plain: true })
            .collect();
        Reply::Rows { op: 0, cols }
    };
    Program {
        name: name.into(),
        ops: vec![op],
        trips,
        slots,
        writes,
        tenant: statement.tenant,
        single: !writes,
        cursors: Vec::new(),
        reply,
    }
}

/// Checks every text and has the driver prepare it, at the start.
pub(crate) fn ready<D: Driver>(driver: &D, owner: &str, statements: &[Statement]) -> Res<Vec<Ready<D>>> {
    statements
        .iter()
        .enumerate()
        .map(|(at, statement)| {
            let name = format!("{owner}.fixed[{at}]");
            let refused = |why: String| Error::new(format!("db.fixed: statement \"{name}\""), why);
            let text = fixed_text::read(&statement.sql, statement.tenant).map_err(refused)?;
            Ready::of_program(driver, program(name.clone(), text, statement)).map_err(refused)
        })
        .collect()
}
