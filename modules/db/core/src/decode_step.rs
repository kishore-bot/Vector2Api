//! Decodes the steps of a plan, its answer and the plan itself.

use v2_sdk::Val;

use crate::cells::{boolean, fields, id, ids, list, option, parts, text, variant, MAX_DEPTH};
use crate::decode_expr::{conds, order, pairs, refusal, test, value};
use crate::error::{Error, Res};
use crate::model::{FieldId, ModelId};
use crate::plan::{Answer, Order, Plan, Step, StepId, Sum, Value};

/// One step. The variant names are the words of the Python side.
pub fn step(raw: &Val, depth: usize) -> Res<Step> {
    const AT: &str = "decode_step";
    if depth > MAX_DEPTH {
        return Err(Error::new(AT, "the plan is nested too deeply"));
    }
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "get" => {
            let f = parts(rest, 3, AT)?;
            Step::Get {
                model: ModelId(id(&f[0], AT)?),
                key: value(&f[1], depth + 1)?,
                wheres: Vec::new(),
                lock: boolean(&f[2], AT)?,
            }
        }
        "find" => {
            let f = parts(rest, 5, AT)?;
            Step::Find {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
                order: orders(&f[2])?,
                limit: opt_value(&f[3], depth)?,
                lock: boolean(&f[4], AT)?,
            }
        }
        "count" => {
            let f = parts(rest, 2, AT)?;
            Step::Count {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
            }
        }
        "add" => {
            let f = parts(rest, 3, AT)?;
            Step::Add {
                model: ModelId(id(&f[0], AT)?),
                values: pairs(&f[1], depth)?,
                each: opt_value(&f[2], depth)?,
            }
        }
        "change" => {
            let f = parts(rest, 3, AT)?;
            Step::Change {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
                set: pairs(&f[2], depth)?,
            }
        }
        "remove" => {
            let f = parts(rest, 2, AT)?;
            Step::Remove {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
            }
        }
        "save" => {
            let f = parts(rest, 4, AT)?;
            Step::Save {
                model: ModelId(id(&f[0], AT)?),
                key: value(&f[1], depth + 1)?,
                wheres: Vec::new(),
                set: pairs(&f[2], depth)?,
                version: opt_value(&f[3], depth)?,
            }
        }
        "set_many" => {
            let f = parts(rest, 4, AT)?;
            Step::SetMany {
                model: ModelId(id(&f[0], AT)?),
                wheres: Vec::new(),
                each: value(&f[1], depth + 1)?,
                key: value(&f[2], depth + 1)?,
                set: pairs(&f[3], depth)?,
            }
        }
        "check" => {
            let f = parts(rest, 2, AT)?;
            Step::Check {
                test: test(&f[0], depth + 1)?,
                error: refusal(&f[1])?,
            }
        }
        "group" => {
            let f = parts(rest, 6, AT)?;
            Step::Group {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
                by: ids(&f[2], AT)?.into_iter().map(FieldId).collect(),
                sums: sums(&f[3])?,
                order: group_order(&f[4])?,
                limit: opt_value(&f[5], depth)?,
            }
        }
        "page" => {
            let f = parts(rest, 5, AT)?;
            Step::Page {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
                order: orders(&f[2])?,
                size: value(&f[3], depth + 1)?,
                cursor: value(&f[4], depth + 1)?,
            }
        }
        "take" => {
            let f = parts(rest, 5, AT)?;
            Step::Take {
                model: ModelId(id(&f[0], AT)?),
                wheres: conds(&f[1], depth + 1)?,
                order: orders(&f[2])?,
                limit: value(&f[3], depth + 1)?,
                set: pairs(&f[4], depth)?,
            }
        }
        "put" => {
            let f = parts(rest, 4, AT)?;
            Step::Put {
                model: ModelId(id(&f[0], AT)?),
                values: pairs(&f[1], depth)?,
                on: ids(&f[2], AT)?.into_iter().map(FieldId).collect(),
                set: pairs(&f[3], depth)?,
            }
        }
        other => {
            return Err(Error::new(
                AT,
                format!("unknown step \"{other}\"; write get, find, count, add, change, set_many, remove, save, check, group, page, take or put"),
            ));
        }
    })
}

/// The answer of the function.
pub fn answer(raw: &Val, depth: usize) -> Res<Answer> {
    const AT: &str = "decode_answer";
    if depth > MAX_DEPTH {
        return Err(Error::new(AT, "the answer is nested too deeply"));
    }
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "nothing" => {
            parts(rest, 0, AT)?;
            Answer::Nothing
        }
        "value" => {
            let f = parts(rest, 1, AT)?;
            Answer::Value(value(&f[0], depth + 1)?)
        }
        "rows" | "page" => {
            let f = parts(rest, 2, AT)?;
            let step = StepId(id(&f[0], AT)?);
            let fields = named_fields(&f[1])?;
            if name == "rows" {
                Answer::Rows { step, fields }
            } else {
                Answer::Page { step, fields }
            }
        }
        "page_as" => {
            let f = parts(rest, 4, AT)?;
            Answer::NamedPage {
                step: StepId(id(&f[0], AT)?),
                fields: named_fields(&f[1])?,
                names: [Box::from(text(&f[2], AT)?), Box::from(text(&f[3], AT)?)],
            }
        }
        "column" => {
            let f = parts(rest, 2, AT)?;
            Answer::Column { step: StepId(id(&f[0], AT)?), field: FieldId(id(&f[1], AT)?) }
        }
        "groups" => {
            let f = parts(rest, 2, AT)?;
            let names = list(&f[1], AT)?
                .iter()
                .map(|cell| text(cell, AT).map(Box::from))
                .collect::<Res<Vec<_>>>()?;
            Answer::Groups {
                step: StepId(id(&f[0], AT)?),
                names,
            }
        }
        "object" => {
            let f = parts(rest, 1, AT)?;
            let items = list(&f[0], AT)?
                .iter()
                .map(|cell| -> Res<(Box<str>, Answer)> {
                    let pair = fields(cell, 2, AT)?;
                    Ok((
                        text(&pair[0], AT)?.into(),
                        answer(&pair[1], depth + 1)?,
                    ))
                })
                .collect::<Res<Vec<_>>>()?;
            Answer::Object(items)
        }
        "list" => {
            let f = parts(rest, 1, AT)?;
            let items = list(&f[0], AT)?.iter().map(|cell| answer(cell, depth + 1));
            Answer::List(items.collect::<Res<Vec<_>>>()?)
        }
        other => {
            return Err(Error::new(
                AT,
                format!("unknown answer \"{other}\"; write nothing, value, rows, page, groups, object or list"),
            ));
        }
    })
}

/// The whole plan: name, steps and answer.
pub fn plan(raw: &Val) -> Res<Plan> {
    const AT: &str = "decode_plan";
    let f = fields(raw, 3, AT)?;
    let steps = list(&f[1], AT)?
        .iter()
        .map(|cell| step(cell, 0))
        .collect::<Res<Vec<_>>>()?;
    Ok(Plan {
        name: text(&f[0], AT)?.into(),
        steps,
        answer: answer(&f[2], 0)?,
    })
}

fn opt_value(raw: &Val, depth: usize) -> Res<Option<Value>> {
    match option(raw) {
        Some(inner) => Ok(Some(value(inner, depth + 1)?)),
        None => Ok(None),
    }
}

fn orders(raw: &Val) -> Res<Vec<Order>> {
    list(raw, "decode_step")?
        .iter()
        .map(order)
        .collect()
}

/// Each sum: a sum name and an optional field.
fn sums(raw: &Val) -> Res<Vec<(Sum, Option<FieldId>)>> {
    const AT: &str = "decode_sum";
    list(raw, AT)?
        .iter()
        .map(|cell| -> Res<(Sum, Option<FieldId>)> {
            let pair = fields(cell, 2, AT)?;
            let sum = match text(&pair[0], AT)? {
                "count" => Sum::Count,
                "count_distinct" => Sum::CountDistinct,
                "sum" => Sum::Sum,
                "average" => Sum::Average,
                "least" => Sum::Least,
                "most" => Sum::Most,
                other => {
                    return Err(Error::new(
                        AT,
                        format!("unknown sum \"{other}\"; write count, count_distinct, sum, average, least or most"),
                    ));
                }
            };
            let field = match option(&pair[1]) {
                Some(inner) => Some(FieldId(id(inner, AT)?)),
                None => None,
            };
            Ok((sum, field))
        })
        .collect()
}

/// Each order of a group: a place in `by` then `sums`, and whether it goes down.
fn group_order(raw: &Val) -> Res<Vec<(u16, bool)>> {
    const AT: &str = "decode_group_order";
    list(raw, AT)?
        .iter()
        .map(|cell| -> Res<(u16, bool)> {
            let pair = fields(cell, 2, AT)?;
            Ok((id(&pair[0], AT)?, boolean(&pair[1], AT)?))
        })
        .collect()
}

fn named_fields(raw: &Val) -> Res<Vec<(Box<str>, FieldId)>> {
    const AT: &str = "decode_answer_fields";
    list(raw, AT)?
        .iter()
        .map(|cell| -> Res<(Box<str>, FieldId)> {
            let pair = fields(cell, 2, AT)?;
            Ok((
                text(&pair[0], AT)?.into(),
                FieldId(id(&pair[1], AT)?),
            ))
        })
        .collect()
}
