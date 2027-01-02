//! Grouped and paged reads, and the reply made from the results of the steps.

use std::sync::Arc;

use crate::check_plan::MAX_PAGE;
use crate::compile::{too_many, Build, Produced, Shape, View};
use crate::datum::Datum;
use crate::op::Op;
use crate::error::Res;
use crate::model::{FieldId, Kind, ModelId};
use crate::seal::part;
use crate::plan::{Answer, Math, Order, Step, Sum, Value};
use crate::program::{Col, Hidden, Name, Need, Reply, Source};
use crate::compile_step::{model_of, row_limit};

pub(crate) fn group(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Group { model, wheres, by, sums, order, limit } = step else {
        return Err(b.fail("internal: group expected"));
    };
    b.group_order(*model, by, sums, order)?;
    let filter = b.scope(*model, wheres)?;
    let (limit_slot, cap) = row_limit(b, limit.as_ref())?;
    let op = b.push_op(
        Op::Group {
            model: *model,
            filter,
            by: by.clone(),
            sums: sums.clone(),
            order: order.clone(),
            limit: limit_slot,
        },
        None,
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols: Vec::new(),
        shape: Shape::Groups,
        cursor: Vec::new(),
    });
    if let Some(cap) = cap {
        b.must(op, Need::AtMost(cap), too_many(cap));
    }
    Ok(())
}

/// A page reads one row more than its size, to see whether more follow. Its order
/// fields are fetched too, so the cursor can be written.
pub(crate) fn page(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Page { model, wheres, order, size, cursor } = step else {
        return Err(b.fail("internal: page expected"));
    };
    let cursor = match cursor {
        Value::Arg { arg, path } => Some((*arg, path)),
        Value::Const(Datum::Null) => None,
        _ => return Err(b.fail("the cursor must be an argument or None")),
    };
    // The key is the last order field, so the order is unique and a page never skips
    // rows that have equal values in the other fields.
    let key = b.model(*model)?.key;
    let mut order = order.clone();
    if !order.iter().any(|item| item.field == key) {
        order.push(Order { field: key, down: false });
    }
    // The database orders and the cursor goes by the stored columns; what the
    // developer reads names the fields of the class.
    let stored = b.stored_order(*model, &order)?;
    let kinds = stored
        .iter()
        .map(|item| b.field(*model, item.field).map(|found| found.kind))
        .collect::<Res<Vec<Kind>>>()?;
    let sealed = hidden(b, index, *model, (&order, &stored), cursor.map(|(arg, path)| (arg, path.as_slice())))?;
    if let Some(found) = &sealed {
        b.sealed.push((u16::try_from(index).unwrap_or(u16::MAX), Arc::clone(found)));
    }
    if let Some((arg, path)) = cursor {
        if b.cursors.iter().any(|known| known.arg == arg && *known.path == path[..]) {
            return Err(b.fail("two pages read one cursor argument; give each page its own"));
        }
        let path = path.clone().into_boxed_slice();
        b.cursors.push(crate::program::CursorSpec { arg, path, kinds, sealed: sealed.clone() });
    }
    let filter = b.scope(*model, wheres)?;
    let mut cols = b.needed[index].clone();
    for item in &stored {
        if !cols.contains(&item.field) {
            cols.push(item.field);
        }
    }
    let size_src = b.source(size)?;
    let size_slot = b.slot(size_src.clone());
    b.range_slot(size_slot, 1, MAX_PAGE, "size");
    let limit = b.slot(Source::Math {
        op: Math::Add,
        left: Box::new(size_src),
        right: Box::new(Source::Const(Datum::Int(1))),
    });
    let mut after = Vec::with_capacity(order.len());
    for position in 0..order.len() {
        after.push(b.slot(match cursor {
            Some((arg, path)) => {
                let mut at = path.clone();
                at.push(u16::try_from(position).unwrap_or(u16::MAX));
                Source::Arg {
                    arg,
                    path: at.into_boxed_slice(),
                }
            }
            None => Source::Const(Datum::Null),
        }));
    }
    let mut cursor_cols = Vec::with_capacity(order.len());
    for item in &stored {
        let column = crate::program::column_of(&cols, item.field)
            .ok_or_else(|| b.fail("an order field is missing from the page"))?;
        cursor_cols.push(column);
    }
    let op = b.push_op(
        Op::Page {
            model: *model,
            fields: cols.clone(),
            filter,
            order: stored,
            after,
            limit,
        },
        None,
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::Page { size: size_slot },
        cursor: cursor_cols,
    });
    Ok(())
}

/// An order field that an answer of a page leaves out, with None; or that only a
/// route may leave out, with the name of its class.
type Left<'a> = (FieldId, Option<&'a str>);

fn left_out<'a>(answer: &Answer, step: usize, order: &[Order], views: &'a [View]) -> Option<Left<'a>> {
    // What is certain comes before a guess.
    let first = |found: &mut dyn Iterator<Item = Left<'a>>| {
        let mut guess = None;
        for left in found {
            if left.1.is_none() {
                return Some(left);
            }
            guess = guess.or(Some(left));
        }
        guess
    };
    match answer {
        Answer::Page { step: of, fields } | Answer::NamedPage { step: of, fields, .. } if usize::from(of.0) == step => {
            first(&mut order.iter().filter_map(|item| match fields.iter().find(|(_, shown)| *shown == item.field) {
                None => Some((item.field, None)),
                Some((name, _)) => narrowed(fields, views, name).map(|class| (item.field, Some(class))),
            }))
        }
        Answer::Object(items) => first(&mut items.iter().filter_map(|(_, inner)| left_out(inner, step, order, views))),
        Answer::List(items) => first(&mut items.iter().filter_map(|inner| left_out(inner, step, order, views))),
        _ => None,
    }
}

/// A class of a route that can make the answer smaller and lose `name`: one with
/// fields of the answer only, without this one.
fn narrowed<'a>(fields: &[(Box<str>, FieldId)], views: &'a [View], name: &str) -> Option<&'a str> {
    let has = |wanted: &str| fields.iter().any(|(shown, _)| &**shown == wanted);
    let lost = views.iter().find(|view| {
        !view.fields.iter().any(|field| &**field == name) && view.fields.iter().all(|field| has(field))
    });
    lost.map(|view| &*view.name)
}

/// Whether the cursor of a page must be sealed. Only for the models of the app: a
/// module pages for itself.
fn hidden(
    b: &Build<'_>,
    step: usize,
    model: ModelId,
    (order, stored): (&[Order], &[Order]),
    cursor: Option<(u16, &[u16])>,
) -> Res<Option<Arc<Hidden>>> {
    let Some((field, route)) = left_out(&b.plan.answer, step, order, b.views).filter(|_| crate::owners::of_app(b.cat)) else {
        return Ok(None);
    };
    let owner = b.model(model)?;
    let mut page = Vec::new();
    part(&mut page, b.plan.name.as_bytes());
    part(&mut page, owner.table.as_bytes());
    // Bound to the stored names: a cursor from before `Sorted()`, or from another
    // version of the order, does not open.
    for item in stored {
        part(&mut page, b.field(model, item.field)?.name.as_bytes());
        part(&mut page, &[u8::from(item.down)]);
    }
    if let Some((arg, path)) = cursor {
        part(&mut page, &arg.to_be_bytes());
        for place in path {
            part(&mut page, &place.to_be_bytes());
        }
    }
    let field = b.field(model, field)?.name.clone();
    let route = route.map(Box::from);
    Ok(Some(Arc::new(Hidden { field, page: page.into(), tenant: owner.tenant.is_some(), route })))
}

/// The reply of the answer, from the results of the steps.
pub fn reply(b: &mut Build<'_>, answer: &Answer) -> Res<Reply> {
    Ok(match answer {
        Answer::Nothing => Reply::Nothing,
        Answer::Value(value) => {
            let slot = b.slot_of(value)?;
            match b.sources.get(usize::from(slot.0)) {
                Some(Source::Cells { shape, field, .. }) => Reply::Document {
                    slot,
                    shape: std::sync::Arc::clone(shape),
                    field: field.clone(),
                },
                _ => Reply::Slot(slot),
            }
        }
        Answer::Rows { step, fields } => {
            let produced = b.produced_of(step.0)?;
            let cols = columns(b, step.0, &produced, fields)?;
            match produced.shape {
                Shape::One | Shape::Put => Reply::Row { op: produced.op, cols },
                Shape::Many => Reply::Rows { op: produced.op, cols },
                _ => return Err(b.fail("the rows answer needs a get, find, add, take or put step")),
            }
        }
        Answer::NamedPage { step, fields, names } => {
            let mut page = reply(b, &Answer::Page { step: *step, fields: fields.clone() })?;
            if let Reply::Page { names: given, .. } = &mut page {
                *given = Some(Box::new([Name::new(&names[0]), Name::new(&names[1])]));
            }
            page
        }
        Answer::Page { step, fields } => {
            let produced = b.produced_of(step.0)?;
            let cols = columns(b, step.0, &produced, fields)?;
            match produced.shape {
                Shape::Page { size } => Reply::Page {
                    op: produced.op,
                    cols,
                    size,
                    cursor: produced.cursor.into_boxed_slice(),
                    sealed: b.sealed.iter().find(|(of, _)| *of == step.0).map(|(_, found)| Arc::clone(found)),
                    names: None,
                },
                _ => return Err(b.fail("the page answer needs a page step")),
            }
        }
        Answer::Column { step, field } => {
            let produced = b.produced_of(step.0)?;
            let model = b.plan.steps.get(usize::from(step.0)).and_then(model_of);
            let model = model.ok_or_else(|| b.fail("internal: the answer reads a step without a model"))?;
            let name = b.field_name(model, *field)?.into_boxed_str();
            let cols = columns(b, step.0, &produced, &[(name, *field)])?;
            let Some(col) = cols.into_vec().pop() else {
                return Err(b.fail("internal: a column answer has no column"));
            };
            Reply::Column { op: produced.op, col: Box::new(col), one: matches!(produced.shape, Shape::One) }
        }
        Answer::Groups { step, names } => {
            let produced = b.produced_of(step.0)?;
            let spans = group_spans(b, step.0)?;
            let cols = names
                .iter()
                .enumerate()
                .map(|(place, name)| Col {
                    name: Name::new(name),
                    column: u16::try_from(place).unwrap_or(u16::MAX),
                    shape: None,
                    sealed: None,
                    span: spans.get(place).copied().unwrap_or(false),
                    plain: !spans.get(place).copied().unwrap_or(false),
                })
                .collect();
            Reply::Groups {
                op: produced.op,
                cols,
            }
        }
        Answer::Object(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (name, inner) in items {
                out.push((Name::new(name), reply(b, inner)?));
            }
            Reply::Object(out.into_boxed_slice())
        }
        Answer::List(items) => Reply::List(items.iter().map(|inner| reply(b, inner)).collect::<Res<_>>()?),
    })
}

/// Which columns of a grouped read are durations: the fields it groups by, then
/// the sums that keep the kind of their field.
fn group_spans(b: &Build<'_>, step: u16) -> Res<Vec<bool>> {
    let Some(Step::Group { model, by, sums, .. }) = b.plan.steps.get(usize::from(step)) else {
        return Ok(Vec::new());
    };
    let span = |field: FieldId| b.field(*model, field).map(|found| found.kind == Kind::Duration);
    let mut spans = by.iter().map(|field| span(*field)).collect::<Res<Vec<bool>>>()?;
    for (sum, field) in sums {
        spans.push(match field {
            Some(field) if !matches!(sum, Sum::Count | Sum::CountDistinct) => span(*field)?,
            _ => false,
        });
    }
    Ok(spans)
}

fn columns(b: &Build<'_>, step: u16, produced: &Produced, fields: &[(Box<str>, FieldId)]) -> Res<Box<[Col]>> {
    let model = b
        .plan
        .steps
        .get(usize::from(step))
        .and_then(model_of)
        .ok_or_else(|| b.fail("internal: the answer reads a step without a model"))?;
    fields
        .iter()
        .map(|(name, field)| -> Res<Col> {
            let column = crate::program::column_of(&produced.cols, *field).ok_or_else(|| {
                b.fail(format!("the answer reads field {}, which the step does not give", field.0))
            })?;
            let found = b.field(model, *field)?;
            let sealed = if found.encrypted {
                let owner = b.model(model)?;
                let key = crate::program::column_of(&produced.cols, owner.key)
                    .ok_or_else(|| b.fail("internal: a sealed field needs the key of its row"))?;
                Some((crate::seal::Column::of(owner, *field), key))
            } else {
                None
            };
            Ok(Col {
                name: Name::new(name),
                column,
                shape: found.shape.clone(),
                sealed,
                plain: found.shape.is_none() && !found.encrypted && found.kind != Kind::Duration,
                span: found.kind == Kind::Duration,
            })
        })
        .collect()
}
