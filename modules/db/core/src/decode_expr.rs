//! Decodes values, conditions, tests and orders. Each node is a variant or a struct
//! as the Python side writes it (see `.claude/stage3.md`).

use v2_sdk::Val;

use crate::cells::{boolean, datum, fields, id, ids, list, option, parts, text, variant, MAX_DEPTH};
use crate::error::{Error, Res};
use crate::model::{FieldId, ModelId};
use crate::plan::{CallerPart, Cond, Math, Order, Refusal, Sign, StepId, Test, Value};

pub fn value(raw: &Val, depth: usize) -> Res<Value> {
    const AT: &str = "decode_value";
    guard(depth, AT)?;
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "const" => {
            let f = parts(rest, 1, AT)?;
            Value::Const(datum(&f[0], AT, depth + 1)?)
        }
        "arg" => {
            let f = parts(rest, 2, AT)?;
            Value::Arg {
                arg: id(&f[0], AT)?,
                path: ids(&f[1], AT)?,
            }
        }
        "row" => {
            let f = parts(rest, 2, AT)?;
            Value::Row {
                step: StepId(id(&f[0], AT)?),
                field: FieldId(id(&f[1], AT)?),
            }
        }
        "counted" => {
            let f = parts(rest, 1, AT)?;
            Value::Counted(StepId(id(&f[0], AT)?))
        }
        "now" => {
            parts(rest, 0, AT)?;
            Value::Now
        }
        "caller" => {
            let f = parts(rest, 1, AT)?;
            Value::Caller(match text(&f[0], AT)? {
                "user" => CallerPart::User,
                "tenant" => CallerPart::Tenant,
                "permissions" => CallerPart::Permissions,
                other => return Err(Error::new(AT, format!("unknown caller value \"{other}\"; write user, tenant or permissions"))),
            })
        }
        "was_new" => {
            let f = parts(rest, 1, AT)?;
            Value::Inserted(StepId(id(&f[0], AT)?))
        }
        "clock" => {
            let f = parts(rest, 1, AT)?;
            Value::Clock(match option(&f[0]) {
                Some(inner) => Some(Box::new(value(inner, depth + 1)?)),
                None => None,
            })
        }
        "item" => {
            let f = parts(rest, 1, AT)?;
            Value::Item {
                path: ids(&f[0], AT)?,
            }
        }
        "column" => {
            let f = parts(rest, 1, AT)?;
            Value::Column(FieldId(id(&f[0], AT)?))
        }
        "math" => {
            let f = parts(rest, 3, AT)?;
            Value::Math {
                op: math(text(&f[0], AT)?)?,
                left: Box::new(value(&f[1], depth + 1)?),
                right: Box::new(value(&f[2], depth + 1)?),
            }
        }
        other => {
            return Err(Error::new(
                AT,
                format!("unknown value \"{other}\"; write const, arg, row, counted, was_new, now, clock, item, column or math"),
            ));
        }
    })
}

/// A condition of `where=`.
pub fn cond(raw: &Val, depth: usize) -> Res<Cond> {
    const AT: &str = "decode_cond";
    guard(depth, AT)?;
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "compare" => {
            let f = parts(rest, 3, AT)?;
            Cond::Compare {
                field: FieldId(id(&f[0], AT)?),
                sign: sign(text(&f[1], AT)?)?,
                value: value(&f[2], depth + 1)?,
            }
        }
        "in" => {
            let f = parts(rest, 2, AT)?;
            Cond::In {
                field: FieldId(id(&f[0], AT)?),
                values: value(&f[1], depth + 1)?,
            }
        }
        "in_rows" => {
            let f = parts(rest, 4, AT)?;
            Cond::InRows {
                field: FieldId(id(&f[0], AT)?),
                model: ModelId(id(&f[1], AT)?),
                take: FieldId(id(&f[2], AT)?),
                wheres: conds(&f[3], depth + 1)?,
            }
        }
        "contains" | "starts_with" | "contains_nocase" | "starts_with_nocase" | "search" => {
            let f = parts(rest, 2, AT)?;
            let field = FieldId(id(&f[0], AT)?);
            let value = value(&f[1], depth + 1)?;
            match name {
                "contains" => Cond::Contains { field, value, fold: false },
                "starts_with" => Cond::StartsWith { field, value, fold: false },
                "contains_nocase" => Cond::Contains { field, value, fold: true },
                "starts_with_nocase" => Cond::StartsWith { field, value, fold: true },
                _ => Cond::Search { field, value },
            }
        }
        "all" => {
            let f = parts(rest, 1, AT)?;
            Cond::All(conds(&f[0], depth + 1)?)
        }
        "any" => {
            let f = parts(rest, 1, AT)?;
            Cond::Any(conds(&f[0], depth + 1)?)
        }
        "not" => {
            let f = parts(rest, 1, AT)?;
            Cond::Not(Box::new(cond(&f[0], depth + 1)?))
        }
        "given" => {
            let f = parts(rest, 2, AT)?;
            Cond::Given {
                value: value(&f[0], depth + 1)?,
                part: Box::new(cond(&f[1], depth + 1)?),
            }
        }
        other => {
            return Err(Error::new(
                AT,
                format!("unknown condition \"{other}\"; write compare, in, in_rows, contains, starts_with, search, all, any, not or given"),
            ));
        }
    })
}

/// A list of conditions, each one checked.
pub fn conds(raw: &Val, depth: usize) -> Res<Vec<Cond>> {
    list(raw, "decode_cond")?
        .iter()
        .map(|cell| cond(cell, depth))
        .collect()
}

/// A condition of `check`.
pub fn test(raw: &Val, depth: usize) -> Res<Test> {
    const AT: &str = "decode_test";
    guard(depth, AT)?;
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "compare" => {
            let f = parts(rest, 3, AT)?;
            Test::Compare {
                left: value(&f[0], depth + 1)?,
                sign: sign(text(&f[1], AT)?)?,
                right: value(&f[2], depth + 1)?,
            }
        }
        "all" | "any" => {
            let f = parts(rest, 1, AT)?;
            let items = list(&f[0], AT)?
                .iter()
                .map(|cell| test(cell, depth + 1))
                .collect::<Res<Vec<_>>>()?;
            if name == "all" {
                Test::All(items)
            } else {
                Test::Any(items)
            }
        }
        "not" => {
            let f = parts(rest, 1, AT)?;
            Test::Not(Box::new(test(&f[0], depth + 1)?))
        }
        other => {
            return Err(Error::new(
                AT,
                format!("unknown test \"{other}\"; write compare, all, any or not"),
            ));
        }
    })
}

/// A struct of two fields: the field id and whether it goes down.
pub fn order(raw: &Val) -> Res<Order> {
    const AT: &str = "decode_order";
    let f = fields(raw, 2, AT)?;
    Ok(Order {
        field: FieldId(id(&f[0], AT)?),
        down: boolean(&f[1], AT)?,
    })
}

/// A struct of two texts: the code and the message of a refusal.
pub fn refusal(raw: &Val) -> Res<Refusal> {
    const AT: &str = "decode_refusal";
    let f = fields(raw, 2, AT)?;
    let code = text(&f[0], AT)?;
    let message = text(&f[1], AT)?;
    if code.is_empty() || message.is_empty() {
        return Err(Error::new(AT, "a refusal needs a code and a message"));
    }
    Ok(Refusal {
        code: code.into(),
        message: message.into(),
    })
}

/// A list of `(field, value)` pairs, each a struct of two fields.
pub fn pairs(raw: &Val, depth: usize) -> Res<Vec<(FieldId, Value)>> {
    const AT: &str = "decode_pairs";
    list(raw, AT)?
        .iter()
        .map(|cell| -> Res<(FieldId, Value)> {
            let f = fields(cell, 2, AT)?;
            Ok((FieldId(id(&f[0], AT)?), value(&f[1], depth + 1)?))
        })
        .collect()
}

fn sign(name: &str) -> Res<Sign> {
    Ok(match name {
        "equal" => Sign::Equal,
        "not_equal" => Sign::NotEqual,
        "less" => Sign::Less,
        "less_equal" => Sign::LessEqual,
        "greater" => Sign::Greater,
        "greater_equal" => Sign::GreaterEqual,
        other => {
            return Err(Error::new(
                "decode_sign",
                format!("unknown sign \"{other}\"; write equal, not_equal, less, less_equal, greater or greater_equal"),
            ));
        }
    })
}

fn math(name: &str) -> Res<Math> {
    Ok(match name {
        "add" => Math::Add,
        "sub" => Math::Sub,
        "mul" => Math::Mul,
        other => {
            return Err(Error::new(
                "decode_math",
                format!("unknown operator \"{other}\"; write add, sub or mul"),
            ));
        }
    })
}

fn guard(depth: usize, at: &str) -> Res<()> {
    if depth > MAX_DEPTH {
        Err(Error::new(at, "the condition is nested too deeply; split it"))
    } else {
        Ok(())
    }
}
