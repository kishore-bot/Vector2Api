//! `Update`: lock the rows, check the links, then one statement that computes
//! every new value from the old ones, writes them and changes the relationships.

use v2_db::model::{Catalog, Field, FieldId, Kind, Model};
use v2_db::op::{Filter, Owned, Put};
use v2_db::plan::Math;

use crate::cypher::insert::Required;
use crate::cypher::link::{self, Link};
use crate::cypher::matching::matching;
use crate::cypher::names::{quote, sort_of, words_of};
use crate::cypher::read::{lock_ids, returned};
use crate::cypher::stmt::{Ctx, Stmt, field_at};
use crate::value::encode::Enc;

#[derive(Debug)]
pub struct Update {
    /// The ids (`c0`) of the rows, locked.
    pub lock: Stmt,
    pub links: Vec<Link>,
    pub required: Vec<Required>,
    /// `$ids` and `$tidN`. Without `give` it returns the number of rows.
    pub write: Stmt,
    pub gives: bool,
}

/// The assignments of one statement: `WITH n, <expr> AS x0` and `SET n.p = x0`.
/// Every right side is computed before the first write, so it reads old values.
#[derive(Default)]
pub(crate) struct Assign {
    lets: Vec<String>,
    sets: Vec<String>,
}

impl Assign {
    /// ` WITH n, ... SET ...`, or nothing when nothing is written.
    pub(crate) fn clause(&self) -> String {
        if self.sets.is_empty() {
            return String::new();
        }
        format!(" WITH n, {} SET {}", self.lets.join(", "), self.sets.join(", "))
    }

    fn add(&mut self, prop: &str, expr: String) {
        let alias = format!("x{}", self.lets.len());
        self.lets.push(format!("{expr} AS {alias}"));
        self.sets.push(format!("n.{} = {alias}", quote(prop)));
    }
}

/// # Errors
/// A value cannot be written on Neo4j, or a link cannot be made.
pub fn update(
    catalog: &Catalog,
    model: &Model,
    filter: &Filter,
    set: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<Update, String> {
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let lock = lock_ids(Ctx::new(catalog), model, filter)?;
    let mut cx = Ctx::new(catalog);
    let base = matching(&mut cx, model, "n", Some("elementId(n) IN $ids"), filter)?;
    let mut assign = Assign::default();
    let mut required = Vec::new();
    let mut links = Vec::new();
    let mut edges = String::new();
    for (id, put) in set {
        let fd = field_at(model, *id)?;
        if *id == model.key {
            return Err(format!("the key {} cannot change on Neo4j", fd.name));
        }
        write_field(&mut cx, model, fd, put, &mut assign)?;
        if !fd.nullable {
            need_slots(model, fd, put, &mut required)?;
        }
        if fd.refers.is_some() {
            let Put::Slot(slot) = put else {
                return Err(format!("{} is a link, so it is set from a plain value", fd.name));
            };
            let (link, edge) = link::build(catalog, model, *id, owned, *slot, false)?;
            let i = links.len();
            edges.push(' ');
            edges.push_str(&edge.remove("n"));
            edges.push(' ');
            edges.push_str(&edge.create("n", &format!("t{i}"), &format!("$tid{i}")));
            links.push(link);
        }
    }
    let gives = !give.is_empty();
    let (items, kinds) = if gives {
        returned(model, "n", give)?
    } else {
        ("count(n) AS c0".to_owned(), vec![Kind::Int])
    };
    let text = format!("{base}{}{edges} RETURN {items}", assign.clause());
    Ok(Update { lock, links, required, write: cx.finish(text, kinds), gives })
}

/// One field: its value, and the hidden properties that follow it.
pub(crate) fn write_field(
    cx: &mut Ctx<'_>,
    model: &Model,
    fd: &Field,
    put: &Put,
    assign: &mut Assign,
) -> Result<(), String> {
    match put {
        Put::Slot(slot) => {
            let value = cx.slot(*slot, Enc::Value(fd.kind));
            assign.add(&fd.name, value);
            if fd.kind == Kind::Decimal {
                let value = cx.slot(*slot, Enc::Sort);
                assign.add(&sort_of(&fd.name), value);
            }
            if fd.searchable {
                if fd.kind != Kind::Text {
                    return Err(format!("{} is searchable, so it must be a text field", fd.name));
                }
                let value = cx.slot(*slot, Enc::Words);
                assign.add(&words_of(&fd.name), value);
            }
        }
        Put::Column(other) => {
            let from = field_at(model, *other)?;
            let same = from.kind == fd.kind || (from.kind == Kind::Int && fd.kind == Kind::Float);
            if !same {
                return Err(format!("{} cannot take the value of {}: the kinds differ", fd.name, from.name));
            }
            if fd.searchable && !from.searchable {
                return Err(format!(
                    "{} is searchable and {} is not, so Neo4j cannot copy its words; send the value instead",
                    fd.name, from.name
                ));
            }
            assign.add(&fd.name, format!("n.{}", quote(&from.name)));
            if fd.kind == Kind::Decimal {
                assign.add(&sort_of(&fd.name), format!("n.{}", quote(&sort_of(&from.name))));
            }
            if fd.searchable {
                assign.add(&words_of(&fd.name), format!("n.{}", quote(&words_of(&from.name))));
            }
        }
        Put::Clock(plus) => {
            let now = crate::cypher::clock::now(cx, *plus);
            assign.add(&fd.name, now);
        }
        Put::Math { .. } => {
            if !matches!(fd.kind, Kind::Int | Kind::Float | Kind::Duration) {
                return Err(format!("arithmetic works on numbers only, and {} is not one", fd.name));
            }
            let expr = arithmetic(cx, model, fd, put)?;
            let expr = if fd.kind == Kind::Float { finite(&expr) } else { expr };
            assign.add(&fd.name, expr);
        }
    }
    Ok(())
}

/// Neo4j keeps Infinity, which no later answer can show. The other branch is a
/// whole number past 64 bits, which it refuses; it reads the row, so it is not
/// worked out before.
fn finite(expr: &str) -> String {
    format!("CASE WHEN abs({expr}) <= 1.7976931348623157e308 THEN {expr} ELSE 9223372036854775807 + toInteger(abs(sign({expr}))) END")
}

fn arithmetic(cx: &mut Ctx<'_>, model: &Model, to: &Field, put: &Put) -> Result<String, String> {
    Ok(match put {
        Put::Slot(slot) => cx.slot(*slot, Enc::Value(to.kind)),
        Put::Clock(_) => return Err("the database clock is a whole value, not a part of a sum".into()),
        Put::Column(other) => {
            let from = field_at(model, *other)?;
            if !matches!(from.kind, Kind::Int | Kind::Float | Kind::Duration) {
                return Err(format!("arithmetic works on numbers only, and {} is not one", from.name));
            }
            // Neo4j would store the sum with a point, and no later read takes it.
            if from.kind == Kind::Float && to.kind != Kind::Float {
                return Err(format!("{} cannot take a sum with {}: a number with a point", to.name, from.name));
            }
            format!("n.{}", quote(&from.name))
        }
        Put::Math { op, left, right } => {
            let sign = match op {
                Math::Add => "+",
                Math::Sub => "-",
                Math::Mul => "*",
            };
            let left = arithmetic(cx, model, to, left)?;
            let right = arithmetic(cx, model, to, right)?;
            format!("({left} {sign} {right})")
        }
    })
}

/// The slots that must hold a value so that a required field is not removed. A
/// column that can be empty cannot be checked before the write, so it is refused.
fn need_slots(model: &Model, fd: &Field, put: &Put, out: &mut Vec<Required>) -> Result<(), String> {
    match put {
        Put::Slot(slot) => out.push(Required { slot: slot.0, field: fd.name.clone() }),
        // The clock is never empty.
        Put::Clock(_) => {}
        Put::Column(other) => {
            let from = field_at(model, *other)?;
            if from.nullable {
                return Err(format!(
                    "{} is required and {} can be empty, so Neo4j would remove {} for an empty one",
                    fd.name, from.name, fd.name
                ));
            }
        }
        Put::Math { left, right, .. } => {
            need_slots(model, fd, left, out)?;
            need_slots(model, fd, right, out)?;
        }
    }
    Ok(())
}
