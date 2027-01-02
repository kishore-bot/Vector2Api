//! Values of a write: a put of a row (a placeholder, a column, or a sum of them),
//! and the order of the assignments of one `SET` in MySQL.

use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::Put;
use v2_db::plan::Math;

use crate::cx::{Cx, field_of};
use crate::script_dialect::{Engine, ScriptDialect};

/// The text of a put. `row` is the alias of the row being changed: a column needs it,
/// an insert has none.
pub(crate) fn put_value(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    model: &Model,
    row: Option<&str>,
    put: &Put,
    kind: Kind,
) -> Result<String, String> {
    match put {
        Put::Slot(slot) => cx.arg(*slot, kind, false),
        Put::Clock(plus) => cx.clock(*plus),
        Put::Column(id) => {
            let f = field_of(model, *id)?;
            match row {
                Some(alias) => Ok(format!("{}.{}", d.quote(alias), d.quote(&f.name))),
                None => Err(format!("a new row cannot use the value of {}", f.name)),
            }
        }
        Put::Math { op, left, right } => {
            if kind == Kind::Decimal && d.engine() == Engine::Sqlite {
                return Err(format!(
                    "arithmetic on the decimal {} is not exact on SQLite: store it as an integer or set the value in code",
                    model.name
                ));
            }
            let l = put_value(cx, d, model, row, left, kind)?;
            let r = put_value(cx, d, model, row, right, kind)?;
            let sign = match op {
                Math::Add => "+",
                Math::Sub => "-",
                Math::Mul => "*",
            };
            let sum = format!("({l} {sign} {r})");
            // SQLite makes a number with a point of a whole number that is too
            // large, and Infinity of a float, and keeps both: the functions
            // refuse them, as PostgreSQL does.
            Ok(match (d.engine(), kind) {
                (Engine::Sqlite, Kind::Int | Kind::Duration) => format!("vector2_int{sum}"),
                (Engine::Sqlite, Kind::Float) => format!("vector2_float{sum}"),
                _ => sum,
            })
        }
    }
}

/// The fields that a put reads from the row.
pub(crate) fn reads(put: &Put, out: &mut Vec<FieldId>) {
    match put {
        Put::Slot(_) | Put::Clock(_) => {}
        Put::Column(id) => out.push(*id),
        Put::Math { left, right, .. } => {
            reads(left, out);
            reads(right, out);
        }
    }
}

/// The order of the assignments of one `SET`. MySQL reads the assignments from left
/// to right and sees the new values: a column that another assignment reads must be
/// written after it. `sets[i].1` are the fields that assignment `i` reads.
pub(crate) fn assign_order(sets: &[(FieldId, Vec<FieldId>)]) -> Result<Vec<usize>, String> {
    let n = sets.len();
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut count = vec![0usize; n];
    for (i, (_, reads_i)) in sets.iter().enumerate() {
        for (j, (written_j, _)) in sets.iter().enumerate() {
            // Assignment i reads what j writes: i must come first.
            if i != j && reads_i.contains(written_j) {
                before[i].push(j);
                count[j] += 1;
            }
        }
    }
    let mut ready: Vec<usize> = (0..n).filter(|&i| count[i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(i) = ready.pop() {
        order.push(i);
        for &j in &before[i] {
            count[j] -= 1;
            if count[j] == 0 {
                ready.push(j);
            }
        }
    }
    if order.len() != n {
        return Err("the new values of one update read each other in a circle: split the update in two".into());
    }
    Ok(order)
}
