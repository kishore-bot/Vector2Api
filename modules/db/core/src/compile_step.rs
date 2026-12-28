//! Compiles each step into statements. Every read and write goes through the
//! rules of `compile_value` (tenant, deleted, owned), so no step can skip them.

use crate::check_plan::{MAX_PAGE, MAX_ROWS};
use crate::compile::{default_cap, default_limit, slots_of, too_many, Build, Produced, Shape};
use crate::datum::Datum;
use crate::op::{Filter, Op, Put, Slot};
use crate::error::Res;
use crate::driver::Fault;
use crate::failure::Failure;
use crate::model::{FieldId, Kind, Made, ModelId};
use crate::plan::{Answer, Math, Order, Sign, Step, Test, Value};
use crate::program::{Col, Gate, Name, Need, Reply, Source};

/// Compiles one step. `index` is its place in the plan.
pub fn step(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    b.model_now = model_of(step);
    match step {
        Step::Get { .. } => get(b, index, step),
        Step::Find { .. } => find(b, index, step),
        Step::Count { .. } => count(b, index, step),
        Step::Add { .. } => add(b, index, step),
        Step::Change { .. } => change(b, index, step),
        Step::Remove { .. } => remove(b, index, step),
        Step::Save { .. } => save(b, step),
        Step::Check { .. } => check(b, step),
        Step::SetMany { .. } => crate::compile_set_many::set_many(b, step),
        Step::Group { .. } => group(b, index, step),
        Step::Page { .. } => page(b, index, step),
        Step::Take { .. } => crate::compile_take::take(b, index, step),
        Step::Put { .. } => crate::compile_put::put(b, index, step),
    }
}

/// The model that a step works on. A check works on no model.
pub(crate) fn model_of(step: &Step) -> Option<ModelId> {
    match step {
        Step::Get { model, .. }
        | Step::Find { model, .. }
        | Step::Count { model, .. }
        | Step::Add { model, .. }
        | Step::Change { model, .. }
        | Step::Remove { model, .. }
        | Step::Save { model, .. }
        | Step::Group { model, .. }
        | Step::Page { model, .. }
        | Step::Take { model, .. }
        | Step::Put { model, .. }
        | Step::SetMany { model, .. } => Some(*model),
        Step::Check { .. } => None,
    }
}

fn get(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Get { model, key, wheres, lock } = step else {
        return Err(b.fail("internal: get expected"));
    };
    let owner = b.model(*model)?;
    let key_slot = b.field_slot(*model, owner.key, key)?;
    let mut parts = b.base(*model)?;
    parts.push(Filter::Compare {
        field: owner.key,
        sign: Sign::Equal,
        slot: key_slot,
    });
    and_wheres(b, &mut parts, wheres)?;
    let filter = Filter::All(parts);
    // The read takes the lock itself, where nothing but the row decides it.
    let mut locking = false;
    if *lock {
        if b.one_lock && crate::compile_lock::of_the_row(&filter) {
            locking = !crate::compile_lock::held(b, *model, &filter);
            b.locked(*model);
        } else {
            b.lock(*model, filter.clone());
        }
    }
    let cols = b.needed[index].clone();
    let limit = b.constant(Datum::Int(1));
    let op = b.push_op(
        Op::Select {
            model: *model,
            fields: cols.clone(),
            filter,
            order: Vec::new(),
            limit,
            lock: locking,
        },
        None,
    );
    let key_name = b.field_name(*model, owner.key)?;
    b.must(op, Need::Rows, Failure::Fault(Fault::Missing { field: key_name }));
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::One,
        cursor: Vec::new(),
    });
    Ok(())
}

/// Adds the conditions of a `get` or a `save`, which only rules of `only` give.
fn and_wheres(b: &mut Build<'_>, parts: &mut Vec<Filter>, wheres: &[crate::plan::Cond]) -> Res<()> {
    for cond in wheres {
        parts.extend(b.filter(cond)?);
    }
    Ok(())
}

fn find(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Find { model, wheres, order, limit, lock } = step else {
        return Err(b.fail("internal: find expected"));
    };
    let filter = b.scope(*model, wheres)?;
    if *lock {
        b.lock(*model, filter.clone());
    }
    let (limit_slot, cap) = row_limit(b, limit.as_ref())?;
    let cols = b.needed[index].clone();
    let op = b.push_op(
        Op::Select {
            model: *model,
            fields: cols.clone(),
            filter,
            order: order.clone(),
            limit: limit_slot,
            lock: false,
        },
        None,
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::Many,
        cursor: Vec::new(),
    });
    if let Some(cap) = cap {
        b.must(op, Need::AtMost(cap), too_many(cap));
    }
    Ok(())
}

/// A read without a limit gets the default one. Its cap is checked afterwards.
fn row_limit(b: &mut Build<'_>, limit: Option<&Value>) -> Res<(Slot, Option<usize>)> {
    match limit {
        Some(value) => {
            let slot = b.slot_of(value)?;
            // A number written in the plan is checked at startup (`check_plan`).
            if !matches!(value, Value::Const(_)) {
                b.range_slot(slot, 1, MAX_ROWS, "limit");
            }
            Ok((slot, None))
        }
        None => Ok((b.constant(Datum::Int(default_limit())), Some(default_cap()))),
    }
}

/// A count joins the counts over the same rows in the open trip, if no write came
/// between them. Then all of them are one statement.
fn count(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Count { model, wheres } = step else {
        return Err(b.fail("internal: count expected"));
    };
    let mut marks = Vec::with_capacity(wheres.len());
    for cond in wheres {
        if let Some(filter) = b.filter(cond)? {
            marks.push(filter);
        }
    }
    let mark = Filter::All(marks);
    let slot = usize::from(model.0);
    let joinable = b
        .counts
        .get(slot)
        .copied()
        .flatten()
        .filter(|op| b.op_trip[*op] == b.trips.len() && b.last_write[slot].is_none_or(|write| write < *op));
    let (op, column) = match joinable {
        Some(op) => {
            let message = b.fail("internal: a joined count is not a count");
            match &mut b.ops[op] {
                Op::Counts { marks, .. } => {
                    marks.push(mark);
                    let column = u16::try_from(marks.len() - 1).unwrap_or(u16::MAX);
                    (op, column)
                }
                _ => return Err(message),
            }
        }
        None => {
            let base = b.base(*model)?;
            let op = b.push_op(
                Op::Counts {
                    model: *model,
                    filter: Filter::All(base),
                    marks: vec![mark],
                },
                None,
            );
            if let Some(entry) = b.counts.get_mut(slot) {
                *entry = Some(op);
            }
            (op, 0)
        }
    };
    b.produced[index] = Some(Produced {
        op,
        column,
        cols: Vec::new(),
        shape: Shape::Count,
        cursor: Vec::new(),
    });
    Ok(())
}

fn add(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Add { model, values, each } = step else {
        return Err(b.fail("internal: add expected"));
    };
    let many = each.is_some();
    let each_src = each.as_ref().map(|value| b.source(value)).transpose()?;
    let like = each_src.as_ref().map(|src| b.slot(src.clone()));
    b.item = each_src;
    let mut written: Vec<(FieldId, Slot)> = Vec::with_capacity(values.len() + 2);
    let mut clocks: Vec<(FieldId, Put)> = Vec::new();
    for (field, value) in values {
        // Never with `each=`: the checks refuse it, and a list holds values only.
        if let Value::Clock(plus) = value
            && !many
        {
            clocks.push((*field, Put::Clock(b.seconds(plus.as_deref())?)));
            continue;
        }
        let is_item = matches!(value, Value::Item { .. });
        let src = b.source(value)?;
        let src = b.written(*model, *field, src, is_item)?;
        let kind = b.field(*model, *field)?.kind;
        let slot = b.lift(src, if is_item { None } else { like }, Some(kind));
        b.byte_limit(*model, *field, slot)?;
        written.push((*field, slot));
    }
    b.item = None;
    let given: Vec<FieldId> = clocks.iter().map(|(field, _)| *field).collect();
    complete_row(b, index, *model, &mut written, like, &given)?;
    let owned = b.owned(&written, *model, many)?;
    b.seal_new(*model, &mut written, many)?;
    let give = b.needed[index].clone();
    let (op, shape) = if many {
        (
            Op::InsertMany {
                model: *model,
                values: written,
                owned,
                give: give.clone(),
            },
            Shape::Many,
        )
    } else {
        (
            Op::Insert {
                model: *model,
                values: written.iter().map(|(field, slot)| (*field, Put::Slot(*slot))).chain(clocks).collect(),
                owned,
                give: give.clone(),
            },
            Shape::One,
        )
    };
    let at = b.push_op(op, Some(*model));
    b.produced[index] = Some(Produced {
        op: at,
        column: 0,
        cols: give,
        shape,
        cursor: Vec::new(),
    });
    Ok(())
}

/// Adds what a new row needs beside the values of the code: a made UUID key, the
/// version, made times, defaults and the tenant. `given` are fields that the code
/// writes in another form (the database clock), so nothing else fills them.
pub(crate) fn complete_row(
    b: &mut Build<'_>,
    index: usize,
    model: ModelId,
    written: &mut Vec<(FieldId, Slot)>,
    like: Option<Slot>,
    given: &[FieldId],
) -> Res<()> {
    let owner = b.model(model)?;
    // A UUID key is made here, the same for every database. A key that the code
    // gives stays; only an empty one is made.
    let key = b.field(model, owner.key)?;
    if key.made == Some(Made::Key) && key.kind == Kind::Uuid {
        let at = written.iter().position(|(field, _)| *field == owner.key);
        let given = at.map(|at| written[at].1);
        let step = u16::try_from(index).map_err(|_| b.fail("internal: too many steps"))?;
        let slot = b.slot(Source::NewKey { step, given, like });
        match at {
            Some(at) => written[at].1 = slot,
            None => written.push((owner.key, slot)),
        }
    }
    // The engine's own values: the version starts at 1, a made time is now, and
    // a default is used when the code gives nothing.
    for (index_field, field) in owner.fields.iter().enumerate() {
        let id = FieldId(index_field as u16);
        if given.contains(&id) || written.iter().any(|(known, _)| *known == id) {
            continue;
        }
        let src = if Some(id) == owner.version || field.made == Some(Made::Version) {
            Source::Const(Datum::Int(1))
        } else if field.made == Some(Made::Now) {
            Source::Now
        } else if let Some(default) = &field.default {
            Source::Const(default.clone())
        } else {
            continue;
        };
        let slot = b.lift(src, like, Some(field.kind));
        written.push((id, slot));
    }
    if let Some(tenant) = owner.tenant {
        b.tenant_used = true;
        // No kind: the tenant of the conditions is the same value.
        let slot = b.lift(Source::Tenant, like, None);
        written.push((tenant, slot));
    }
    Ok(())
}

/// What a later step reads of a write: the number of rows it changed.
fn changed(b: &mut Build<'_>, index: usize, op: usize) {
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols: Vec::new(),
        shape: Shape::Changed,
        cursor: Vec::new(),
    });
}

fn change(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Change { model, wheres, set } = step else {
        return Err(b.fail("internal: change expected"));
    };
    let filter = b.scope(*model, wheres)?;
    let mut puts = b.puts(*model, set)?;
    b.bump(*model, &mut puts)?;
    let owned = b.owned(&slots_of(&puts), *model, false)?;
    if b.seals(*model, set.iter().map(|(field, _)| *field))? {
        let row = b.key_of_change(*model, wheres)?;
        b.seal_puts(*model, &mut puts, row)?;
    }
    // A change locks its rows first, so two requests lock the same rows in the
    // same order (the lock is the same as the one a read takes).
    b.lock(*model, filter.clone());
    let op = b.push_op(
        Op::Update {
            model: *model,
            filter,
            set: puts,
            owned,
            give: Vec::new(),
        },
        Some(*model),
    );
    changed(b, index, op);
    Ok(())
}

/// Removes mark the rows deleted when the model has a deleted field; otherwise
/// the rows are deleted.
fn remove(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Remove { model, wheres } = step else {
        return Err(b.fail("internal: remove expected"));
    };
    let filter = b.scope(*model, wheres)?;
    b.lock(*model, filter.clone());
    let op = match b.model(*model)?.deleted {
        Some(deleted) => {
            let src = if b.field(*model, deleted)?.kind == Kind::Time {
                Source::Now
            } else {
                Source::Const(Datum::Bool(true))
            };
            let slot = b.slot(src);
            let mut puts = vec![(deleted, Put::Slot(slot))];
            b.bump(*model, &mut puts)?;
            b.push_op(
                Op::Update {
                    model: *model,
                    filter,
                    set: puts,
                    owned: Vec::new(),
                    give: Vec::new(),
                },
                Some(*model),
            )
        }
        None => b.push_op(Op::Delete { model: *model, filter }, Some(*model)),
    };
    changed(b, index, op);
    Ok(())
}

/// A save: with a version, it locks the row, checks that the row is there and
/// that its version is the one given, and then writes. Without one, the update
/// itself says whether the row was there.
fn save(b: &mut Build<'_>, step: &Step) -> Res<()> {
    let Step::Save { model, key, wheres, set, version } = step else {
        return Err(b.fail("internal: save expected"));
    };
    let owner = b.model(*model)?;
    let key_slot = b.field_slot(*model, owner.key, key)?;
    let mut parts = b.base(*model)?;
    parts.push(Filter::Compare {
        field: owner.key,
        sign: Sign::Equal,
        slot: key_slot,
    });
    // In the key filter and not in the version mark: a row outside is not found.
    and_wheres(b, &mut parts, wheres)?;
    let key_filter = Filter::All(parts);
    let mut puts = b.puts(*model, set)?;
    b.bump(*model, &mut puts)?;
    let owned = b.owned(&slots_of(&puts), *model, false)?;
    b.seal_puts(*model, &mut puts, key_slot)?;
    let key_name = b.field_name(*model, owner.key)?;
    match version {
        Some(value) => {
            let Some(version_field) = owner.version else {
                return Err(b.fail("save with a version needs a version field on the model"));
            };
            let version_slot = b.slot_of(value)?;
            b.lock(*model, key_filter.clone());
            let counts = b.push_op(
                Op::Counts {
                    model: *model,
                    filter: key_filter.clone(),
                    marks: vec![
                        Filter::All(Vec::new()),
                        Filter::Compare {
                            field: version_field,
                            sign: Sign::Equal,
                            slot: version_slot,
                        },
                    ],
                },
                None,
            );
            b.expect(counts, Need::Positive { column: 0 }, Failure::Fault(Fault::Missing { field: key_name }));
            b.expect(
                counts,
                Need::Positive { column: 1 },
                Failure::Fault(Fault::Taken {
                    rule: format!("{}.version", owner.name),
                }),
            );
            b.close();
            b.push_op(
                Op::Update {
                    model: *model,
                    filter: key_filter,
                    set: puts,
                    owned,
                    give: Vec::new(),
                },
                Some(*model),
            );
        }
        None => {
            let op = b.push_op(
                Op::Update {
                    model: *model,
                    filter: key_filter,
                    set: puts,
                    owned,
                    give: Vec::new(),
                },
                Some(*model),
            );
            b.must(op, Need::Changed, Failure::Fault(Fault::Missing { field: key_name }));
        }
    }
    Ok(())
}

/// A check: its gate runs after the statements before it, and ends the trip.
fn check(b: &mut Build<'_>, step: &Step) -> Res<()> {
    let Step::Check { test, error } = step else {
        return Err(b.fail("internal: check expected"));
    };
    let gate = gate_of(b, test)?;
    b.open.gates.push((gate, error.clone()));
    b.close();
    Ok(())
}

fn gate_of(b: &mut Build<'_>, test: &Test) -> Res<Gate> {
    Ok(match test {
        Test::Compare { left, sign, right } => {
            let kind = compare_kind(b, left, right)?;
            let l = b.slot_of(left)?;
            let r = b.slot_of(right)?;
            Gate::Compare {
                left: l,
                sign: *sign,
                right: r,
                kind,
            }
        }
        Test::All(items) => Gate::All(gates_of(b, items)?),
        Test::Any(items) => Gate::Any(gates_of(b, items)?),
        Test::Not(inner) => Gate::Not(Box::new(gate_of(b, inner)?)),
    })
}

/// The kind of a value that a check compares, when the plan says it. An argument
/// has no kind here; it takes the kind of the other side.
fn value_kind(b: &Build<'_>, value: &Value) -> Res<Option<Kind>> {
    Ok(match value {
        Value::Row { step, field } => {
            let model = b
                .plan
                .steps
                .get(usize::from(step.0))
                .and_then(model_of)
                .ok_or_else(|| b.fail("internal: a row reads no model"))?;
            Some(b.field(model, *field)?.kind)
        }
        Value::Const(Datum::Int(_)) | Value::Counted(_) => Some(Kind::Int),
        Value::Const(Datum::Float(_)) => Some(Kind::Float),
        Value::Const(Datum::Bool(_)) | Value::Inserted(_) => Some(Kind::Bool),
        Value::Const(Datum::Time(_)) | Value::Now => Some(Kind::Time),
        _ => None,
    })
}

/// The kind that two compared values are ordered by. Two kinds that cannot be
/// compared are refused when the plan loads, not when a request runs.
fn compare_kind(b: &Build<'_>, left: &Value, right: &Value) -> Res<Option<Kind>> {
    let l = value_kind(b, left)?;
    let r = value_kind(b, right)?;
    if l == Some(Kind::Json) || r == Some(Kind::Json) {
        return Err(b.fail("a JSON value cannot be compared; compare a field of another kind"));
    }
    Ok(match (l, r) {
        (None, other) | (other, None) => other,
        (Some(a), Some(c)) if a == c => Some(a),
        (Some(Kind::Decimal), Some(Kind::Int)) | (Some(Kind::Int), Some(Kind::Decimal)) => Some(Kind::Decimal),
        (Some(Kind::Int), Some(Kind::Float)) | (Some(Kind::Float), Some(Kind::Int)) => Some(Kind::Float),
        (Some(a), Some(c)) => {
            return Err(b.fail(format!(
                "a {} cannot be compared with a {}; compare values of one kind",
                crate::check_value::kind_name(a),
                crate::check_value::kind_name(c)
            )));
        }
    })
}

fn gates_of(b: &mut Build<'_>, items: &[Test]) -> Res<Vec<Gate>> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(gate_of(b, item)?);
    }
    Ok(out)
}

fn group(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Group { model, wheres, by, sums, order, limit } = step else {
        return Err(b.fail("internal: group expected"));
    };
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
fn page(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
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
    let kinds = order
        .iter()
        .map(|item| b.field(*model, item.field).map(|found| found.kind))
        .collect::<Res<Vec<Kind>>>()?;
    if let Some((arg, _)) = cursor {
        if b.cursors.iter().any(|known| known.arg == arg) {
            return Err(b.fail("two pages read one cursor argument; give each page its own"));
        }
        b.cursors.push(crate::program::CursorSpec { arg, kinds });
    }
    let filter = b.scope(*model, wheres)?;
    let mut cols = b.needed[index].clone();
    for item in &order {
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
    for item in &order {
        let column = crate::program::column_of(&cols, item.field)
            .ok_or_else(|| b.fail("an order field is missing from the page"))?;
        cursor_cols.push(column);
    }
    let op = b.push_op(
        Op::Page {
            model: *model,
            fields: cols.clone(),
            filter,
            order: order.clone(),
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
            let cols = names
                .iter()
                .enumerate()
                .map(|(place, name)| Col {
                    name: Name::new(name),
                    column: u16::try_from(place).unwrap_or(u16::MAX),
                    shape: None,
                    sealed: None,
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
            })
        })
        .collect()
}
